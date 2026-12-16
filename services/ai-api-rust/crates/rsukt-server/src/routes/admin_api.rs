use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use chrono::Utc;
use rsukt_core::{DatasetRecord, GraphEdge, GraphNode, UserRole};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::routes::auth_api::UserOut;
use crate::security::{AdminUser, ApiError, ResearcherUser};
use crate::AppState;

#[derive(Debug, Deserialize)]
pub struct AuditQuery {
    pub limit: Option<usize>,
    pub action: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UserAdminPatchReq {
    pub role: Option<String>,
    pub is_active: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct CreateDatasetReq {
    pub dataset_id: String,
    pub department: String,
    pub content_text: String,
    pub source_file: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateNodeReq {
    pub id: String,
    pub label: String,
    pub node_type: String,
    pub department: String,
}

#[derive(Debug, Deserialize)]
pub struct CreateEdgeReq {
    pub source: String,
    pub target: String,
    pub relation: String,
    pub reason: String,
}

#[derive(Debug, Deserialize)]
pub struct TrainTextReq {
    pub extra_texts: Option<Vec<String>>,
    pub distill_via_api: Option<bool>,
    pub max_api_calls: Option<usize>,
}

pub async fn dashboard(
    State(state): State<AppState>,
    AdminUser(admin): AdminUser,
) -> impl IntoResponse {
    let users = state.store.list_users().unwrap_or_default().len();
    let sessions = state.store.count_all_sessions().unwrap_or(0);
    let feedback = state.store.list_feedback().unwrap_or_default();
    let likes = feedback.iter().filter(|f| f.feedback_type == "LIKE").count();
    let dislikes = feedback.iter().filter(|f| f.feedback_type == "DISLIKE").count();
    let total_fb = feedback.len();
    let rag_chunks = state.rag.read().expect("rag rwlock").total_chunks();
    let custom_datasets = state.store.list_datasets().unwrap_or_default().len();

    Json(json!({
        "status": "active",
        "system_time": Utc::now().to_rfc3339(),
        "admin_user": admin.username,
        "runtime": "Rust Axum + Redb + Native Multi-Agent",
        "metrics": {
            "total_registered_users": users,
            "total_chat_sessions": sessions,
            "total_dataset_records": rag_chunks + custom_datasets,
            "approved_knowledge_records": rag_chunks,
            "feedback_metrics": {
                "total": total_fb,
                "likes": likes,
                "dislikes": dislikes,
                "satisfaction_ratio": ((likes as f64 / total_fb.max(1) as f64) * 1000.0).round() / 1000.0
            }
        }
    }))
}

pub async fn audit_logs(
    State(state): State<AppState>,
    AdminUser(_): AdminUser,
    Query(q): Query<AuditQuery>,
) -> impl IntoResponse {
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let logs = state
        .store
        .list_audit_logs(limit, q.action.as_deref())
        .unwrap_or_default();
    Json(logs)
}

pub async fn list_users(
    State(state): State<AppState>,
    AdminUser(_): AdminUser,
) -> impl IntoResponse {
    let users: Vec<UserOut> = state
        .store
        .list_users()
        .unwrap_or_default()
        .iter()
        .map(UserOut::from)
        .collect();
    Json(users)
}

pub async fn update_user(
    State(state): State<AppState>,
    ResearcherUser(admin): ResearcherUser,
    Path(user_id): Path<String>,
    Json(req): Json<UserAdminPatchReq>,
) -> Result<impl IntoResponse, ApiError> {
    if admin.id == user_id {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Admin Riset tidak boleh mengubah peran atau status akunnya sendiri.",
        ));
    }
    let mut target = state
        .store
        .find_user_by_id(&user_id)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Pengguna tidak ditemukan."))?;

    let was_researcher = target.role == UserRole::Researcher && target.is_active;
    let new_role = req
        .role
        .as_deref()
        .map(UserRole::parse_normalized)
        .unwrap_or(target.role);
    let new_active = req.is_active.unwrap_or(target.is_active);
    let stays_researcher = new_role == UserRole::Researcher && new_active;

    if was_researcher && !stays_researcher {
        let count = state.store.count_active_researchers().unwrap_or(1);
        if count <= 1 {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "Admin Riset aktif terakhir tidak dapat dicabut atau dinonaktifkan.",
            ));
        }
    }

    target.role = new_role;
    target.is_active = new_active;
    target.updated_at = Utc::now();
    let _ = state.store.update_user(&target);
    let _ = state.store.record_audit(
        Some(admin.id),
        "ADMIN_USER_UPDATE",
        "USER",
        Some(target.id.clone()),
        "SUCCESS",
        None,
        Some(format!("role={}, active={}", target.role.as_str(), target.is_active)),
    );
    Ok(Json(UserOut::from(&target)))
}

pub async fn list_feedback(
    State(state): State<AppState>,
    AdminUser(_): AdminUser,
) -> impl IntoResponse {
    let items = state.store.list_feedback().unwrap_or_default();
    Json(items)
}

pub async fn list_datasets(
    State(state): State<AppState>,
    ResearcherUser(_): ResearcherUser,
) -> impl IntoResponse {
    let custom = state.store.list_datasets().unwrap_or_default();
    let rag = state.rag.read().expect("rag rwlock");
    Json(json!({
        "bundled_approved_count": rag.total_chunks(),
        "custom_records": custom
    }))
}

pub async fn create_dataset(
    State(state): State<AppState>,
    ResearcherUser(admin): ResearcherUser,
    Json(req): Json<CreateDatasetReq>,
) -> Result<impl IntoResponse, ApiError> {
    let mut hasher = Sha256::new();
    hasher.update(req.content_text.as_bytes());
    let checksum = format!("{:x}", hasher.finalize());

    let rec = DatasetRecord {
        id: Uuid::new_v4().to_string(),
        dataset_id: req.dataset_id,
        source_file: req.source_file.unwrap_or_else(|| "research_upload.txt".into()),
        source_format: "TEXT".into(),
        source_version: "1.0.0".into(),
        content_text: req.content_text,
        annotation_label: Some(req.department),
        access_scope: "PUBLIC".into(),
        checksum,
        approval_status: "PENDING".into(),
        created_at: Utc::now(),
    };
    state
        .store
        .upsert_dataset(&rec)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let _ = state.store.record_audit(
        Some(admin.id),
        "DATASET_UPLOADED",
        "DATASET",
        Some(rec.id.clone()),
        "SUCCESS",
        None,
        None,
    );
    Ok((StatusCode::CREATED, Json(rec)))
}

pub async fn approve_dataset(
    State(state): State<AppState>,
    ResearcherUser(admin): ResearcherUser,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let mut rec = state
        .store
        .get_dataset(&id)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Dataset tidak ditemukan."))?;
    rec.approval_status = "APPROVED".to_string();
    let _ = state.store.upsert_dataset(&rec);
    state.rebuild_rag_index();
    let _ = state.store.record_audit(
        Some(admin.id),
        "DATASET_APPROVED_AND_INDEXED",
        "DATASET",
        Some(rec.id.clone()),
        "SUCCESS",
        None,
        None,
    );
    Ok(Json(rec))
}

pub async fn graph_all(
    State(state): State<AppState>,
    ResearcherUser(_): ResearcherUser,
) -> impl IntoResponse {
    let g = state.graph.read().expect("graph rwlock");
    Json(json!({
        "nodes": g.nodes,
        "edges": g.edges
    }))
}

pub async fn create_graph_node(
    State(state): State<AppState>,
    ResearcherUser(_): ResearcherUser,
    Json(req): Json<CreateNodeReq>,
) -> impl IntoResponse {
    let node = GraphNode {
        id: req.id,
        label: req.label,
        node_type: req.node_type,
        department: req.department,
    };
    let _ = state.store.upsert_graph_node(&node);
    {
        let mut g = state.graph.write().expect("graph rwlock");
        g.nodes.push(node.clone());
    }
    (StatusCode::CREATED, Json(node))
}

pub async fn create_graph_edge(
    State(state): State<AppState>,
    ResearcherUser(_): ResearcherUser,
    Json(req): Json<CreateEdgeReq>,
) -> impl IntoResponse {
    let mut g = state.graph.write().expect("graph rwlock");
    let next_id = g.edges.iter().map(|e| e.id).max().unwrap_or(0) + 1;
    let edge = GraphEdge {
        id: next_id,
        source: req.source,
        target: req.target,
        relation: req.relation,
        reason: req.reason,
    };
    let _ = state.store.upsert_graph_edge(&edge);
    g.edges.push(edge.clone());
    (StatusCode::CREATED, Json(edge))
}

pub async fn get_brain_status(
    State(state): State<AppState>,
    AdminUser(_): AdminUser,
) -> impl IntoResponse {
    let b = state.brain.read().expect("brain rwlock");
    Json(json!({
        "version": b.version,
        "metrics": b.metrics,
        "departments": b.dept_classifier.classes,
        "llm_api_configured": state.llm.is_configured()
    }))
}

pub async fn train_text_model(
    State(state): State<AppState>,
    ResearcherUser(admin): ResearcherUser,
    req_opt: Option<Json<TrainTextReq>>,
) -> Result<impl IntoResponse, ApiError> {
    let req = req_opt.map(|j| j.0).unwrap_or(TrainTextReq {
        extra_texts: None,
        distill_via_api: Some(false),
        max_api_calls: Some(4),
    });
    let extra = req.extra_texts.unwrap_or_default();
    let new_brain = if req.distill_via_api.unwrap_or(false) && state.llm.is_configured() {
        rsukt_agent::train_with_ai_api_distillation(
            &state.llm,
            &extra,
            req.max_api_calls.unwrap_or(4).min(12),
        )
        .await
    } else {
        let mut examples = rsukt_agent::load_all_training_examples();
        for txt in extra {
            let clean = txt.trim().to_string();
            if !clean.is_empty() {
                examples.push(rsukt_agent::TrainingExample {
                    prompt: clean.clone(),
                    completion: clean,
                    department: "Umum".to_string(),
                    risk: "sedang".to_string(),
                    mode: "thinking".to_string(),
                    source: "manual_text_training".to_string(),
                });
            }
        }
        rsukt_agent::ClinicalBrain::train_from_examples(examples, 0)
    };

    let _ = new_brain.save_to_file(&state.brain_path);
    let metrics = new_brain.metrics.clone();
    {
        let mut guard = state.brain.write().expect("brain rwlock");
        *guard = new_brain;
    }
    let _ = state.store.record_audit(
        Some(admin.id),
        "MODEL_TRAINED_FROM_TEXT_DATASET",
        "CLINICAL_BRAIN",
        None,
        "SUCCESS",
        None,
        Some(serde_json::to_string(&metrics).unwrap_or_default()),
    );
    Ok(Json(json!({
        "status": "success",
        "message": "Model berhasil dilatih ulang dari dataset teks & API AI (tanpa search engine).",
        "metrics": metrics
    })))
}
