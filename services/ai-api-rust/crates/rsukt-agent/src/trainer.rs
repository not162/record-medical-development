use chrono::Utc;
use rsukt_core::{evaluate_clinical_safety, evaluate_contraindications, mask_pii};
use rsukt_rag::{encode_384d, tokenize_terms};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::llm_gateway::LlmGateway;

const RAW_SFT_THINKING: &str = include_str!("../../../datasets/sft_thinking.jsonl");
const RAW_SFT_FAST: &str = include_str!("../../../datasets/sft_fast.jsonl");
const RAW_AWAM_JSONL: &str = include_str!("../../../datasets/penyakit_umum_awam.jsonl");
const RAW_CLINICAL_CASES: &str = include_str!("../../../datasets/clinical_cases.jsonl");
const RAW_CLINICAL_CSV: &str = include_str!("../../../datasets/df_clinical_combined.csv");
const RAW_KB_JSON: &str = include_str!("../../../datasets/kb_chunks.json");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrainingExample {
    pub prompt: String,
    pub completion: String,
    pub department: String,
    pub risk: String,
    pub mode: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LearnedExemplar {
    pub prompt: String,
    pub completion: String,
    pub department: String,
    pub risk: String,
    pub mode: String,
    pub source: String,
    pub vector: Vec<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NaiveBayesClassifier {
    pub classes: Vec<String>,
    pub vocab: HashSet<String>,
    pub class_doc_counts: HashMap<String, usize>,
    pub class_token_totals: HashMap<String, usize>,
    pub token_counts: HashMap<String, HashMap<String, usize>>,
    pub total_docs: usize,
}

impl NaiveBayesClassifier {
    pub fn train(samples: &[(String, String)]) -> Self {
        let mut classes_set = HashSet::new();
        let mut vocab = HashSet::new();
        let mut class_doc_counts: HashMap<String, usize> = HashMap::new();
        let mut class_token_totals: HashMap<String, usize> = HashMap::new();
        let mut token_counts: HashMap<String, HashMap<String, usize>> = HashMap::new();

        for (text, label) in samples {
            classes_set.insert(label.clone());
            *class_doc_counts.entry(label.clone()).or_insert(0) += 1;
            let tokens = tokenize_with_bigrams(text);
            let cls_map = token_counts.entry(label.clone()).or_default();
            for t in tokens {
                vocab.insert(t.clone());
                *cls_map.entry(t).or_insert(0) += 1;
                *class_token_totals.entry(label.clone()).or_insert(0) += 1;
            }
        }

        let mut classes: Vec<String> = classes_set.into_iter().collect();
        classes.sort();

        Self {
            classes,
            vocab,
            class_doc_counts,
            class_token_totals,
            token_counts,
            total_docs: samples.len().max(1),
        }
    }

    pub fn predict_with_probs(&self, text: &str) -> (String, f64) {
        if self.classes.is_empty() {
            return ("Umum".to_string(), 0.5);
        }
        let tokens = tokenize_with_bigrams(text);
        let v_len = self.vocab.len().max(1) as f64;
        let mut scores: Vec<(String, f64)> = Vec::with_capacity(self.classes.len());

        for cls in &self.classes {
            let doc_c = *self.class_doc_counts.get(cls).unwrap_or(&0) as f64;
            let prior = ((doc_c + 1.0) / (self.total_docs as f64 + self.classes.len() as f64)).ln();
            let tot_tok = *self.class_token_totals.get(cls).unwrap_or(&0) as f64;
            let cls_map = self.token_counts.get(cls);

            let mut log_prob = prior;
            for tok in &tokens {
                if !self.vocab.contains(tok) {
                    continue;
                }
                let cnt = cls_map.and_then(|m| m.get(tok)).copied().unwrap_or(0) as f64;
                log_prob += ((cnt + 1.0) / (tot_tok + v_len)).ln();
            }
            scores.push((cls.clone(), log_prob));
        }

        let max_log = scores
            .iter()
            .map(|(_, s)| *s)
            .fold(f64::NEG_INFINITY, f64::max);
        let exp_sum: f64 = scores.iter().map(|(_, s)| (s - max_log).exp()).sum();
        scores.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let best = &scores[0];
        let conf = ((best.1 - max_log).exp() / exp_sum.max(1e-12) * 1000.0).round() / 1000.0;
        (best.0.clone(), conf)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrainingMetrics {
    pub trained_at: String,
    pub total_examples: usize,
    pub train_examples: usize,
    pub eval_examples: usize,
    pub dept_eval_accuracy: f64,
    pub risk_eval_accuracy: f64,
    pub vocab_size: usize,
    pub exemplar_count: usize,
    pub distilled_via_api_count: usize,
    pub search_engine_used: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClinicalBrain {
    pub version: String,
    pub dept_classifier: NaiveBayesClassifier,
    pub risk_classifier: NaiveBayesClassifier,
    pub exemplars: Vec<LearnedExemplar>,
    pub metrics: TrainingMetrics,
}

#[derive(Debug, Clone)]
pub struct BrainPrediction {
    pub predicted_department: String,
    pub dept_confidence: f64,
    pub predicted_risk: String,
    pub risk_confidence: f64,
    pub top_exemplars: Vec<(LearnedExemplar, f64)>,
}

impl ClinicalBrain {
    pub fn train_from_bundled_datasets() -> Self {
        let examples = load_all_training_examples();
        Self::train_from_examples(examples, 0)
    }

    pub fn train_from_examples(
        mut examples: Vec<TrainingExample>,
        distilled_count: usize,
    ) -> Self {
        if examples.is_empty() {
            examples.push(TrainingExample {
                prompt: "Demam ringan sejak kemarin".into(),
                completion: "Istirahat cukup, minum air putih, pantau suhu tubuh.".into(),
                department: "Umum".into(),
                risk: "rendah".into(),
                mode: "fast".into(),
                source: "fallback".into(),
            });
        }

        // Deterministic 80/20 split by index modulo 5 for reproducible validation
        let mut train_dept = Vec::new();
        let mut eval_dept = Vec::new();
        let mut train_risk = Vec::new();
        let mut eval_risk = Vec::new();

        for (i, ex) in examples.iter().enumerate() {
            let clean_text = mask_pii(&ex.prompt);
            let pair_dept = (clean_text.clone(), ex.department.clone());
            let pair_risk = (clean_text, ex.risk.clone());
            if i % 5 == 0 && examples.len() >= 10 {
                eval_dept.push(pair_dept);
                eval_risk.push(pair_risk);
            } else {
                train_dept.push(pair_dept);
                train_risk.push(pair_risk);
            }
        }
        if eval_dept.is_empty() {
            eval_dept = train_dept.clone();
            eval_risk = train_risk.clone();
        }

        let dept_classifier = NaiveBayesClassifier::train(&train_dept);
        let risk_classifier = NaiveBayesClassifier::train(&train_risk);

        let dept_correct = eval_dept
            .iter()
            .filter(|(t, y)| dept_classifier.predict_with_probs(t).0 == *y)
            .count();
        let risk_correct = eval_risk
            .iter()
            .filter(|(t, y)| risk_classifier.predict_with_probs(t).0 == *y)
            .count();

        let dept_acc =
            ((dept_correct as f64 / eval_dept.len().max(1) as f64) * 1000.0).round() / 1000.0;
        let risk_acc =
            ((risk_correct as f64 / eval_risk.len().max(1) as f64) * 1000.0).round() / 1000.0;

        // Deduplicate exemplars by (mode, prompt) and encode learned sentence vectors
        let mut seen = HashSet::new();
        let mut exemplars = Vec::new();
        for ex in &examples {
            if ex.completion.trim().is_empty() {
                continue;
            }
            let key = format!("{}|{}", ex.mode, ex.prompt.to_lowercase());
            if seen.insert(key) {
                let vec = encode_384d(&format!("{} {}", ex.prompt, ex.department));
                exemplars.push(LearnedExemplar {
                    prompt: mask_pii(&ex.prompt),
                    completion: ex.completion.clone(),
                    department: ex.department.clone(),
                    risk: ex.risk.clone(),
                    mode: ex.mode.clone(),
                    source: ex.source.clone(),
                    vector: vec,
                });
            }
        }

        let metrics = TrainingMetrics {
            trained_at: Utc::now().to_rfc3339(),
            total_examples: examples.len(),
            train_examples: train_dept.len(),
            eval_examples: eval_dept.len(),
            dept_eval_accuracy: dept_acc,
            risk_eval_accuracy: risk_acc,
            vocab_size: dept_classifier.vocab.len(),
            exemplar_count: exemplars.len(),
            distilled_via_api_count: distilled_count,
            search_engine_used: false,
        };

        Self {
            version: "rsukt-text-brain-v2.0".to_string(),
            dept_classifier,
            risk_classifier,
            exemplars,
            metrics,
        }
    }

    pub fn predict_and_recall(&self, query: &str, mode: &str, top_n: usize) -> BrainPrediction {
        let (dept, dept_conf) = self.dept_classifier.predict_with_probs(query);
        let (risk, risk_conf) = self.risk_classifier.predict_with_probs(query);

        let q_vec = encode_384d(query);
        let q_toks: HashSet<String> = tokenize_terms(query).into_iter().collect();

        let mut scored: Vec<(usize, f64)> = self
            .exemplars
            .iter()
            .enumerate()
            .map(|(i, ex)| {
                let cos: f64 = q_vec
                    .iter()
                    .zip(ex.vector.iter())
                    .map(|(a, b)| (*a as f64) * (*b as f64))
                    .sum();
                let ex_toks: HashSet<String> = tokenize_terms(&ex.prompt).into_iter().collect();
                let inter = q_toks.intersection(&ex_toks).count() as f64;
                let union = q_toks.union(&ex_toks).count().max(1) as f64;
                let jac = inter / union;
                let mode_bonus = if ex.mode == mode { 0.08 } else { 0.0 };
                let dept_bonus = if ex.department.eq_ignore_ascii_case(&dept) {
                    0.06
                } else {
                    0.0
                };
                (i, 0.55 * cos + 0.45 * jac + mode_bonus + dept_bonus)
            })
            .collect();

        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let top_exemplars = scored
            .into_iter()
            .filter(|(_, s)| *s >= 0.14)
            .take(top_n)
            .map(|(i, s)| (self.exemplars[i].clone(), (s * 1000.0).round() / 1000.0))
            .collect();

        BrainPrediction {
            predicted_department: dept,
            dept_confidence: dept_conf,
            predicted_risk: risk,
            risk_confidence: risk_conf,
            top_exemplars,
        }
    }

    pub fn save_to_file(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let json = serde_json::to_string_pretty(self).unwrap_or_default();
        std::fs::write(path, json)
    }

    pub fn load_from_file(path: &Path) -> Option<Self> {
        let raw = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(&raw).ok()
    }
}

/// Distills additional verified training examples from the AI API using raw clinical text sentences
/// (zero search engine, pure dataset text + AI API learning).
pub async fn train_with_ai_api_distillation(
    llm: &LlmGateway,
    extra_texts: &[String],
    max_api_calls: usize,
) -> ClinicalBrain {
    let mut examples = load_all_training_examples();
    let mut distilled_count = 0usize;

    if llm.is_configured() {
        let mut prompts_to_learn: Vec<(String, String)> = Vec::new();
        for t in extra_texts.iter().take(max_api_calls) {
            let clean = mask_pii(t.trim());
            if !clean.is_empty() {
                prompts_to_learn.push((clean, "Umum".to_string()));
            }
        }
        if prompts_to_learn.is_empty() {
            for ex in examples.iter().filter(|e| e.source == "df_clinical_combined").take(max_api_calls) {
                prompts_to_learn.push((ex.prompt.clone(), ex.department.clone()));
            }
        }

        for (text, dept) in prompts_to_learn {
            let sys = "Kamu adalah dokter edukator RSUKT. Pelajari kalimat keluhan klinis berikut dan susun ringkasan edukasi pasien dalam bahasa Indonesia sehari-hari (maks 120 kata) beserta tanda bahaya IGD 119. Jangan beri diagnosis pasti atau resep antibiotik.";
            let msgs = vec![
                json!({ "role": "system", "content": sys }),
                json!({ "role": "user", "content": format!("Poli: {dept}\nKalimat keluhan: {text}") }),
            ];
            let empty_rag = rsukt_rag::HybridRagEngine::from_records(Vec::new());
            let empty_graph = rsukt_rag::KnowledgeGraphEngine {
                nodes: Vec::new(),
                edges: Vec::new(),
            };
            let ctx = crate::tools::ToolContext {
                rag: &empty_rag,
                graph: &empty_graph,
                user_memories: &[],
                is_authenticated: false,
            };
            if let Some(res) = llm.generate_with_tools(msgs, "fast", &ctx).await {
                let is_unsafe = evaluate_clinical_safety(&text).is_some()
                    || evaluate_contraindications(&text).is_some();
                examples.push(TrainingExample {
                    prompt: text,
                    completion: res.content,
                    department: dept,
                    risk: if is_unsafe { "tinggi".into() } else { "sedang".into() },
                    mode: "thinking".into(),
                    source: "ai_api_distilled".into(),
                });
                distilled_count += 1;
            }
        }
    }

    ClinicalBrain::train_from_examples(examples, distilled_count)
}

fn tokenize_with_bigrams(text: &str) -> Vec<String> {
    let unigrams = tokenize_terms(text);
    let mut out = unigrams.clone();
    for win in unigrams.windows(2) {
        out.push(format!("{}_{}", win[0], win[1]));
    }
    out
}

pub fn load_all_training_examples() -> Vec<TrainingExample> {
    let mut out = Vec::new();
    parse_sft_jsonl(RAW_SFT_THINKING, "thinking", "sft_thinking", &mut out);
    parse_sft_jsonl(RAW_SFT_FAST, "fast", "sft_fast", &mut out);
    parse_awam_jsonl(RAW_AWAM_JSONL, &mut out);
    parse_clinical_cases_jsonl(RAW_CLINICAL_CASES, &mut out);
    parse_kb_chunks(RAW_KB_JSON, &mut out);
    parse_combined_csv(RAW_CLINICAL_CSV, &mut out);
    out
}

fn parse_sft_jsonl(raw: &str, default_mode: &str, source: &str, out: &mut Vec<TrainingExample>) {
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let Some(msgs) = val.get("messages").and_then(Value::as_array) else {
            continue;
        };
        let mut user_msg = String::new();
        let mut asst_msg = String::new();
        for m in msgs {
            match m.get("role").and_then(Value::as_str) {
                Some("user") => user_msg = m.get("content").and_then(Value::as_str).unwrap_or("").to_string(),
                Some("assistant") => asst_msg = m.get("content").and_then(Value::as_str).unwrap_or("").to_string(),
                _ => {}
            }
        }
        if user_msg.is_empty() || asst_msg.is_empty() {
            continue;
        }
        let meta = val.get("meta");
        let dept = meta
            .and_then(|m| m.get("department"))
            .and_then(Value::as_str)
            .unwrap_or("Umum")
            .to_string();
        let risk = meta
            .and_then(|m| m.get("risk"))
            .and_then(Value::as_str)
            .unwrap_or("sedang")
            .to_string();
        let mode = meta
            .and_then(|m| m.get("mode"))
            .and_then(Value::as_str)
            .unwrap_or(default_mode)
            .to_string();

        out.push(TrainingExample {
            prompt: user_msg,
            completion: asst_msg,
            department: dept,
            risk,
            mode,
            source: source.to_string(),
        });
    }
}

fn parse_awam_jsonl(raw: &str, out: &mut Vec<TrainingExample>) {
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let title = val.get("title").and_then(Value::as_str).unwrap_or("");
        let dept = val.get("department").and_then(Value::as_str).unwrap_or("Umum");
        let text = val.get("text").and_then(Value::as_str).unwrap_or("");
        if !text.is_empty() {
            out.push(TrainingExample {
                prompt: format!("Penjelasan dan pertolongan awal untuk {}", title),
                completion: text.to_string(),
                department: dept.to_string(),
                risk: "sedang".to_string(),
                mode: "thinking".to_string(),
                source: "penyakit_umum_awam".to_string(),
            });
        }
    }
}

fn parse_clinical_cases_jsonl(raw: &str, out: &mut Vec<TrainingExample>) {
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let text = val
            .get("content_text")
            .or_else(|| val.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let dept = val
            .get("annotation_label")
            .or_else(|| val.get("department"))
            .and_then(Value::as_str)
            .unwrap_or("Umum");
        if !text.is_empty() {
            out.push(TrainingExample {
                prompt: text.to_string(),
                completion: text.to_string(),
                department: dept.to_string(),
                risk: "sedang".to_string(),
                mode: "thinking".to_string(),
                source: "clinical_cases".to_string(),
            });
        }
    }
}

fn parse_kb_chunks(raw: &str, out: &mut Vec<TrainingExample>) {
    let Ok(arr) = serde_json::from_str::<Vec<Value>>(raw) else {
        return;
    };
    for item in arr {
        let dept = item.get("department").and_then(Value::as_str).unwrap_or("Umum");
        let text = item.get("text").and_then(Value::as_str).unwrap_or("");
        if !text.is_empty() {
            out.push(TrainingExample {
                prompt: format!("Pedoman klinis {}: {}", dept, text.chars().take(120).collect::<String>()),
                completion: text.to_string(),
                department: dept.to_string(),
                risk: "tinggi".to_string(),
                mode: "thinking".to_string(),
                source: "kb_chunks".to_string(),
            });
        }
    }
}

fn parse_combined_csv(raw: &str, out: &mut Vec<TrainingExample>) {
    for (idx, line) in raw.lines().enumerate() {
        if idx == 0 || line.trim().is_empty() {
            continue;
        }
        // Simple CSV line parser handling quoted first column
        let (text, rest) = if let Some(stripped) = line.strip_prefix('"') {
            if let Some(end_q) = stripped.find("\",") {
                (&stripped[..end_q], &stripped[end_q + 2..])
            } else {
                continue;
            }
        } else if let Some(comma) = line.find(',') {
            (&line[..comma], &line[comma + 1..])
        } else {
            continue;
        };
        let dept = rest.split(',').next().unwrap_or("Umum").trim();
        if !text.is_empty() && !dept.is_empty() {
            let is_emerg = evaluate_clinical_safety(text).is_some();
            out.push(TrainingExample {
                prompt: text.to_string(),
                completion: format!(
                    "Berdasarkan pelatihan teks klinis untuk poli **{}**, keluhan ini memerlukan evaluasi terarah sesuai gejala pasien. Segera ke IGD / hubungi 119 bila ada tanda bahaya.",
                    dept
                ),
                department: dept.to_string(),
                risk: if is_emerg { "tinggi".into() } else { "sedang".into() },
                mode: "fast".into(),
                source: "df_clinical_combined".to_string(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trains_clinical_brain_from_text_datasets_without_search_engine() {
        let brain = ClinicalBrain::train_from_bundled_datasets();
        assert!(!brain.metrics.search_engine_used);
        assert!(brain.metrics.total_examples >= 200);
        assert!(brain.metrics.vocab_size > 100);
        let pred = brain.predict_and_recall("dada nyeri menjalar ke lengan kiri keringat dingin", "thinking", 3);
        assert!(!pred.top_exemplars.is_empty());
        assert_eq!(pred.predicted_department, "Kardiologi");
    }
}
