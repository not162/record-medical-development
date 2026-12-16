use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;
use tracing::warn;

use crate::tools::{execute_tool, tool_definitions, ToolContext, ToolTrace};

#[derive(Debug, Clone)]
pub struct LlmConfig {
    pub api_key: Option<String>,
    pub base_url: String,
    pub default_model: String,
    pub fallback_model: String,
}

impl LlmConfig {
    pub fn from_env() -> Self {
        let api_key = std::env::var("GROQ_API_KEY")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let base_url = std::env::var("LLM_BASE_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "https://api.groq.com/openai/v1".to_string());
        let default_model = std::env::var("GROQ_DEFAULT_MODEL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "llama-3.3-70b-versatile".to_string());
        let fallback_model = std::env::var("GROQ_FALLBACK_MODEL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "llama-3.1-8b-instant".to_string());

        Self {
            api_key,
            base_url,
            default_model,
            fallback_model,
        }
    }
}

#[derive(Debug, Deserialize)]
struct ChatCompletionResponse {
    choices: Vec<Choice>,
}

#[derive(Debug, Deserialize)]
struct Choice {
    message: ResponseMessage,
}

#[derive(Debug, Deserialize, Serialize)]
struct ResponseMessage {
    role: Option<String>,
    content: Option<String>,
    tool_calls: Option<Vec<ToolCall>>,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
struct ToolCall {
    id: String,
    #[serde(rename = "type")]
    call_type: Option<String>,
    function: ToolCallFunction,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
struct ToolCallFunction {
    name: String,
    arguments: String,
}

#[derive(Debug, Clone)]
pub struct LlmGenerationResult {
    pub content: String,
    pub model_used: String,
    pub tool_traces: Vec<ToolTrace>,
}

pub struct LlmGateway {
    client: Client,
    pub config: LlmConfig,
}

impl LlmGateway {
    pub fn new(config: LlmConfig) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(35))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self { client, config }
    }

    pub fn is_configured(&self) -> bool {
        self.config.api_key.is_some()
    }

    pub async fn generate_with_tools(
        &self,
        mut messages: Vec<Value>,
        reasoning_mode: &str,
        tool_ctx: &ToolContext<'_>,
    ) -> Option<LlmGenerationResult> {
        let api_key = self.config.api_key.as_ref()?;
        let active_model = if reasoning_mode == "thinking" {
            self.config.default_model.clone()
        } else {
            self.config.fallback_model.clone()
        };
        let temperature = if reasoning_mode == "thinking" { 0.7 } else { 0.3 };
        let tools = tool_definitions();
        let mut traces = Vec::new();

        for round in 0..3 {
            let payload = if round == 2 {
                json!({
                    "model": active_model,
                    "messages": messages,
                    "temperature": 0.2,
                    "max_tokens": 1024
                })
            } else {
                json!({
                    "model": active_model,
                    "messages": messages,
                    "tools": tools,
                    "temperature": temperature,
                    "max_tokens": 1024
                })
            };

            let resp = self
                .call_model(api_key, &payload)
                .await
                .or_else(|| None);

            let parsed = match resp {
                Some(r) => r,
                None => {
                    // Attempt fallback model once
                    let fb_payload = json!({
                        "model": self.config.fallback_model,
                        "messages": messages,
                        "temperature": 0.2,
                        "max_tokens": 1024
                    });
                    if let Some(fb) = self.call_model(api_key, &fb_payload).await {
                        if let Some(content) = fb.choices.first().and_then(|c| c.message.content.clone()) {
                            return Some(LlmGenerationResult {
                                content,
                                model_used: self.config.fallback_model.clone(),
                                tool_traces: traces,
                            });
                        }
                    }
                    return None;
                }
            };

            let first = parsed.choices.into_iter().next()?;
            let msg = first.message;

            if let Some(tcs) = msg.tool_calls.clone().filter(|v| !v.is_empty()) {
                messages.push(json!({
                    "role": "assistant",
                    "content": msg.content,
                    "tool_calls": tcs
                }));
                for tc in tcs {
                    let parsed_args: Value =
                        serde_json::from_str(&tc.function.arguments).unwrap_or_else(|_| json!({}));
                    let tool_res = execute_tool(&tc.function.name, &parsed_args, tool_ctx);
                    let res_str = serde_json::to_string(&tool_res).unwrap_or_else(|_| "{}".into());
                    traces.push(ToolTrace {
                        tool_name: tc.function.name.clone(),
                        arguments: parsed_args,
                        result_preview: res_str.chars().take(200).collect(),
                    });
                    messages.push(json!({
                        "role": "tool",
                        "tool_call_id": tc.id,
                        "content": res_str
                    }));
                }
                continue;
            }

            if let Some(content) = msg.content.filter(|c| !c.trim().is_empty()) {
                return Some(LlmGenerationResult {
                    content,
                    model_used: active_model,
                    tool_traces: traces,
                });
            }
            return None;
        }
        None
    }

    async fn call_model(&self, api_key: &str, payload: &Value) -> Option<ChatCompletionResponse> {
        let url = format!("{}/chat/completions", self.config.base_url.trim_end_matches('/'));
        match self
            .client
            .post(&url)
            .bearer_auth(api_key)
            .json(payload)
            .send()
            .await
        {
            Ok(res) if res.status().is_success() => match res.json::<ChatCompletionResponse>().await {
                Ok(parsed) => Some(parsed),
                Err(e) => {
                    warn!("Failed parsing LLM response: {}", e);
                    None
                }
            },
            Ok(res) => {
                warn!("LLM endpoint returned status {}", res.status());
                None
            }
            Err(e) => {
                warn!("LLM HTTP error: {}", e);
                None
            }
        }
    }
}
