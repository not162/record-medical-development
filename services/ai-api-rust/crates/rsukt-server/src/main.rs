mod config;
mod routes;
mod security;
mod storage;

use axum::{
    http::HeaderValue,
    routing::{delete, get, patch, post, put},
    Json, Router,
};
use chrono::Utc;
use rsukt_agent::{ClinicalBrain, LlmConfig, LlmGateway, RlhfTracker};
use rsukt_core::{DatasetRecord, User, UserRole};
use rsukt_rag::{HybridRagEngine, KnowledgeGraphEngine};
use serde_json::json;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use tower_http::{cors::CorsLayer, set_header::SetResponseHeaderLayer, trace::TraceLayer};
use tracing::{info, warn};
use uuid::Uuid;

use config::AppConfig;
use security::{hash_password, SlidingRateLimiter};
use storage::RedbStore;

#[derive(Clone)]
pub struct AppState {
    pub config: AppConfig,
    pub store: RedbStore,
    pub rag: Arc<RwLock<HybridRagEngine>>,
    pub graph: Arc<RwLock<KnowledgeGraphEngine>>,
    pub brain: Arc<RwLock<ClinicalBrain>>,
    pub brain_path: PathBuf,
    pub rlhf: Arc<RwLock<RlhfTracker>>,
    pub llm: Arc<LlmGateway>,
    pub login_limiter: SlidingRateLimiter,
    pub chat_limiter: SlidingRateLimiter,
}

impl AppState {
    pub fn rebuild_rag_index(&self) {
        let mut base = HybridRagEngine::load_bundled();
        let custom: Vec<DatasetRecord> = self
            .store
            .list_datasets()
            .unwrap_or_default()
            .into_iter()
            .filter(|d| d.approval_status == "APPROVED")
            .collect();
        if !custom.is_empty() {
            let mut combined = Vec::new();
            let bundled = HybridRagEngine::load_bundled();
            // Keep bundled records alongside approved custom records
            let raw_bundled: Vec<serde_json::Value> = serde_json::from_str(include_str!(
                "../../../datasets/kb_chunks.json"
            ))
            .unwrap_or_default();
            for item in raw_bundled {
                if let (Some(cid), Some(did), Some(dept), Some(txt)) = (
                    item.get("chunk_id").and_then(|v| v.as_str()),
                    item.get("doc_id").and_then(|v| v.as_str()),
                    item.get("department").and_then(|v| v.as_str()),
                    item.get("text").and_then(|v| v.as_str()),
                ) {
                    combined.push(DatasetRecord {
                        id: cid.to_string(),
                        dataset_id: did.to_string(),
                        source_file: "kb_chunks.json".into(),
                        source_format: "JSON".into(),
                        source_version: "2.0.0".into(),
                        content_text: txt.to_string(),
                        annotation_label: Some(dept.to_string()),
                        access_scope: "PUBLIC".into(),
                        checksum: String::new(),
                        approval_status: "APPROVED".into(),
                        created_at: Utc::now(),
                    });
                }
            }
            let _ = bundled;
            combined.extend(custom);
            base.rebuild(combined);
        }
        let mut guard = self.rag.write().expect("rag rwlock");
        *guard = base;
    }
}

fn ensure_default_admins(store: &RedbStore, cfg: &AppConfig) {
    let pw = match &cfg.admin_bootstrap_password {
        Some(p) => p.clone(),
        None if cfg.is_production => {
            warn!("ADMIN_BOOTSTRAP_PASSWORD not set in production; skipping default admin bootstrap");
            return;
        }
        None => {
            info!("Development mode: bootstrapping local 'admin' & 'periset' accounts if missing");
            "password".to_string()
        }
    };

    let seeds = [
        ("admin", "admin@rsukt.go.id", "Admin Operasional RSUKT", UserRole::Admin),
        (
            "periset",
            "periset@rsukt.go.id",
            "Admin Riset RSUKT (Superadmin)",
            UserRole::Researcher,
        ),
    ];

    for (username, email, full_name, role) in seeds {
        if let Ok(None) = store.find_user_by_login(username) {
            if let Ok(hashed) = hash_password(&pw) {
                let now = Utc::now();
                let u = User {
                    id: Uuid::new_v4().to_string(),
                    username: username.to_string(),
                    email: email.to_string(),
                    hashed_password: hashed,
                    full_name: Some(full_name.to_string()),
                    role,
                    is_active: true,
                    created_at: now,
                    updated_at: now,
                };
                if let Err(e) = store.create_user(&u) {
                    warn!("Failed bootstrapping {}: {}", username, e);
                }
            }
        }
    }
}

pub fn build_router(state: AppState) -> Router {
    let api_routes = Router::new()
        .route("/auth/register", post(routes::auth_api::register))
        .route("/auth/login", post(routes::auth_api::login))
        .route("/auth/logout", post(routes::auth_api::logout))
        .route("/auth/me", get(routes::auth_api::me))
        .route("/auth/forgot-password", post(routes::auth_api::forgot_password))
        .route("/auth/reset-password", post(routes::auth_api::reset_password))
        .route(
            "/profile",
            get(routes::auth_api::get_profile).put(routes::auth_api::update_profile),
        )
        .route(
            "/profile/photo",
            put(routes::auth_api::upload_photo).delete(routes::auth_api::delete_photo),
        )
        .route("/privacy/erase", delete(routes::auth_api::erase_patient_history))
        .route(
            "/chat/sessions",
            post(routes::chat_api::create_session).get(routes::chat_api::list_sessions),
        )
        .route(
            "/chat/sessions/{id}",
            get(routes::chat_api::get_session).delete(routes::chat_api::delete_session),
        )
        .route("/chat/sessions/upgrade", post(routes::chat_api::upgrade_session))
        .route("/chat/messages", post(routes::chat_api::post_message))
        .route("/chat/messages/stream", post(routes::chat_api::stream_message))
        .route("/chat/quota", get(routes::chat_api::quota_status))
        .route("/chat/feedback", post(routes::chat_api::submit_feedback))
        .route("/chat/citations/{id}", get(routes::chat_api::get_citation))
        .route(
            "/chat/memory",
            get(routes::chat_api::list_memories)
                .post(routes::chat_api::create_memory)
                .delete(routes::chat_api::clear_memories),
        )
        .route(
            "/chat/memory/{id}",
            patch(routes::chat_api::patch_memory).delete(routes::chat_api::delete_memory),
        )
        .route(
            "/wellness/recommendations",
            post(routes::chat_api::wellness_recommendations),
        )
        .route("/admin/dashboard", get(routes::admin_api::dashboard))
        .route("/admin/audit-logs", get(routes::admin_api::audit_logs))
        .route("/admin/users", get(routes::admin_api::list_users))
        .route("/admin/users/manage", get(routes::admin_api::list_users))
        .route("/admin/users/{id}", patch(routes::admin_api::update_user))
        .route("/admin/feedback", get(routes::admin_api::list_feedback))
        .route(
            "/admin/datasets",
            get(routes::admin_api::list_datasets).post(routes::admin_api::create_dataset),
        )
        .route(
            "/admin/datasets/{id}/approve",
            post(routes::admin_api::approve_dataset),
        )
        .route("/admin/graph/all", get(routes::admin_api::graph_all))
        .route("/admin/graph/nodes", post(routes::admin_api::create_graph_node))
        .route("/admin/graph/edges", post(routes::admin_api::create_graph_edge))
        .route("/admin/models/brain", get(routes::admin_api::get_brain_status))
        .route("/admin/models/train-text", post(routes::admin_api::train_text_model));

    Router::new()
        .route("/health", get(health_handler))
        .route("/", get(routes::pages::index))
        .route("/login", get(routes::pages::login_page))
        .route("/register", get(routes::pages::register_page))
        .route("/forgot-password", get(routes::pages::forgot_password_page))
        .route("/chat", get(routes::pages::chat_page))
        .route("/chat/history", get(routes::pages::chat_history_page))
        .route("/chat/tips", get(routes::pages::chat_tips_page))
        .route("/profile", get(routes::pages::profile_page))
        .route("/settings", get(routes::pages::settings_page))
        .route("/privacy", get(routes::pages::privacy_page))
        .route("/terms", get(routes::pages::terms_page))
        .route("/admin", get(routes::pages::admin_root_redirect))
        .route(
            "/admin/datasets/imports",
            get(routes::pages::admin_datasets_imports),
        )
        .route("/admin/{section}", get(routes::pages::admin_section))
        .route("/manifest.json", get(routes::pages::manifest_json))
        .route("/robots.txt", get(routes::pages::robots_txt))
        .route("/sitemap.xml", get(routes::pages::sitemap_xml))
        .nest("/api/v1", api_routes)
        .layer(SetResponseHeaderLayer::overriding(
            axum::http::header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            axum::http::header::X_FRAME_OPTIONS,
            HeaderValue::from_static("DENY"),
        ))
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

async fn health_handler() -> Json<serde_json::Value> {
    Json(json!({
        "status": "ok",
        "service": "rsukt-rust-agent",
        "stack": "Axum + Askama + Redb + Native Rust Clinical Agent",
        "timestamp": Utc::now().to_rfc3339()
    }))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _ = dotenvy::dotenv();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "rsukt_server=info,tower_http=info".into()),
        )
        .init();

    let cfg = AppConfig::from_env();
    let store = RedbStore::open(&cfg.db_path)?;
    ensure_default_admins(&store, &cfg);

    let rag = HybridRagEngine::load_bundled();
    let mut graph = KnowledgeGraphEngine::load_bundled();
    if let Ok(extra_nodes) = store.list_graph_nodes() {
        for n in extra_nodes {
            if !graph.nodes.iter().any(|x| x.id == n.id) {
                graph.nodes.push(n);
            }
        }
    }
    if let Ok(extra_edges) = store.list_graph_edges() {
        for e in extra_edges {
            if !graph.edges.iter().any(|x| x.id == e.id) {
                graph.edges.push(e);
            }
        }
    }

    let llm = Arc::new(LlmGateway::new(LlmConfig::from_env()));
    let brain_path = PathBuf::from("models/trained_clinical_brain.json");
    let train_only = std::env::args().any(|a| a == "--train");
    let distill = std::env::args().any(|a| a == "--distill");

    let brain = if train_only {
        let b = if distill && llm.is_configured() {
            rsukt_agent::train_with_ai_api_distillation(&llm, &[], 6).await
        } else {
            ClinicalBrain::train_from_bundled_datasets()
        };
        b.save_to_file(&brain_path)?;
        info!(
            "Training complete -> {} (examples={}, dept_acc={}, risk_acc={}, vocab={}, search_engine_used={})",
            brain_path.display(),
            b.metrics.total_examples,
            b.metrics.dept_eval_accuracy,
            b.metrics.risk_eval_accuracy,
            b.metrics.vocab_size,
            b.metrics.search_engine_used
        );
        return Ok(());
    } else if let Some(loaded) = ClinicalBrain::load_from_file(&brain_path) {
        loaded
    } else {
        let trained = ClinicalBrain::train_from_bundled_datasets();
        let _ = trained.save_to_file(&brain_path);
        trained
    };

    info!(
        "Loaded {} KB chunks, {} KG nodes / {} KG edges, Brain examples={} (dept_acc={}), LLM configured: {}",
        rag.total_chunks(),
        graph.nodes.len(),
        graph.edges.len(),
        brain.metrics.total_examples,
        brain.metrics.dept_eval_accuracy,
        llm.is_configured()
    );

    let state = AppState {
        config: cfg.clone(),
        store,
        rag: Arc::new(RwLock::new(rag)),
        graph: Arc::new(RwLock::new(graph)),
        brain: Arc::new(RwLock::new(brain)),
        brain_path,
        rlhf: Arc::new(RwLock::new(RlhfTracker::default())),
        llm,
        login_limiter: SlidingRateLimiter::default(),
        chat_limiter: SlidingRateLimiter::default(),
    };
    state.rebuild_rag_index();

    let addr: SocketAddr = format!("{}:{}", cfg.host, cfg.port).parse()?;
    info!("RSUKT Fullstack Rust server listening on http://{}", addr);

    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, build_router(state)).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    fn test_state() -> AppState {
        let tmp_db = std::env::temp_dir().join(format!("rsukt_test_{}.redb", Uuid::new_v4()));
        let mut cfg = AppConfig::from_env();
        cfg.db_path = tmp_db;
        cfg.is_production = false;
        let store = RedbStore::open(&cfg.db_path).unwrap();
        ensure_default_admins(&store, &cfg);
        AppState {
            config: cfg,
            store,
            rag: Arc::new(RwLock::new(HybridRagEngine::load_bundled())),
            graph: Arc::new(RwLock::new(KnowledgeGraphEngine::load_bundled())),
            brain: Arc::new(RwLock::new(ClinicalBrain::train_from_bundled_datasets())),
            brain_path: std::env::temp_dir().join(format!("rsukt_brain_{}.json", Uuid::new_v4())),
            rlhf: Arc::new(RwLock::new(RlhfTracker::default())),
            llm: Arc::new(LlmGateway::new(LlmConfig {
                api_key: None,
                base_url: "https://api.groq.com/openai/v1".into(),
                default_model: "llama-3.3-70b-versatile".into(),
                fallback_model: "llama-3.1-8b-instant".into(),
            })),
            login_limiter: SlidingRateLimiter::default(),
            chat_limiter: SlidingRateLimiter::default(),
        }
    }

    #[tokio::test]
    async fn health_and_landing_page_return_200() {
        let app = build_router(test_state());
        let res = app
            .clone()
            .oneshot(Request::builder().uri("/health").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), axum::http::StatusCode::OK);

        let home = app
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(home.status(), axum::http::StatusCode::OK);
    }

    #[tokio::test]
    async fn register_login_and_emergency_chat_flow() {
        let app = build_router(test_state());

        let reg_body = json!({
            "username": "pasienuji",
            "email": "pasienuji@example.com",
            "password": "password123",
            "birth_date": "1995-05-10",
            "blood_type": "O+"
        });
        let reg_res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/auth/register")
                    .header("content-type", "application/json")
                    .body(Body::from(reg_body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(reg_res.status(), axum::http::StatusCode::CREATED);

        let login_body = json!({
            "username_or_email": "pasienuji",
            "password": "password123"
        });
        let login_res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/auth/login")
                    .header("content-type", "application/json")
                    .body(Body::from(login_body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(login_res.status(), axum::http::StatusCode::OK);
        let bytes = axum::body::to_bytes(login_res.into_body(), usize::MAX)
            .await
            .unwrap();
        let login_json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let token = login_json["access_token"].as_str().unwrap().to_string();

        let chat_body = json!({
            "session_id": "test-sess-1",
            "content": "Saya punya asma, boleh minum Propranolol?",
            "reasoning_mode": "thinking"
        });
        let chat_res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/chat/messages")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {}", token))
                    .body(Body::from(chat_body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(chat_res.status(), axum::http::StatusCode::OK);
        let cbytes = axum::body::to_bytes(chat_res.into_body(), usize::MAX)
            .await
            .unwrap();
        let chat_json: serde_json::Value = serde_json::from_slice(&cbytes).unwrap();
        assert_eq!(chat_json["safety_alert"], true);
        assert_eq!(chat_json["triage_decision"], "BERBAHAYA");
    }
}
