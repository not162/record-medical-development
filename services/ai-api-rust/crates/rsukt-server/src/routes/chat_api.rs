use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse,
    },
    Json,
};
use chrono::Utc;
use futures_util::stream;
use rsukt_agent::{
    build_rolling_summary, extract_memories_from_turn, AgentTurnInput, ClinicalAgentOrchestrator,
};
use rsukt_core::{
    build_recommendations, evaluate_prompt_injection, mask_pii, tier_for_authenticated, ChatMessage,
    ChatSession, FeedbackRecord, Lifestyle,
};
use serde::Deserialize;
use serde_json::json;
use std::convert::Infallible;
use std::time::Duration;
use uuid::Uuid;

use crate::security::{ApiError, OptionalPatientUser, PatientUser};
use crate::AppState;

#[derive(Debug, Deserialize)]
pub struct CreateSessionReq {
    pub title: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ChatMsgReq {
    pub session_id: String,
    pub content: String,
    pub reasoning_mode: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct FeedbackReq {
    pub session_id: String,
    pub message_id: String,
    pub feedback_type: String,
    pub improvement_category: Option<String>,
    pub notes: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct MemoryCreateReq {
    pub category: String,
    pub content: String,
    pub is_pinned: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct MemoryPatchReq {
    pub category: Option<String>,
    pub content: Option<String>,
    pub is_pinned: Option<bool>,
    pub is_active: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct UpgradeMsg {
    pub sender: Option<String>,
    pub sender_role: Option<String>,
    pub content: String,
}

#[derive(Debug, Deserialize)]
pub struct UpgradeReq {
    pub messages: Vec<UpgradeMsg>,
}

#[derive(Debug, Deserialize)]
pub struct LifestyleReq {
    pub activity: Option<String>,
    pub sleep_hours: Option<f64>,
    pub water_glasses: Option<i32>,
    pub height_cm: Option<f64>,
    pub weight_kg: Option<f64>,
    pub smoker: Option<bool>,
}

pub async fn create_session(
    State(state): State<AppState>,
    PatientUser(user): PatientUser,
    Json(req): Json<CreateSessionReq>,
) -> Result<impl IntoResponse, ApiError> {
    let now = Utc::now();
    let title = req
        .title
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Konsultasi Klinis Baru".to_string());
    let sess = ChatSession {
        id: Uuid::new_v4().to_string(),
        user_id: user.id,
        title,
        summary: None,
        created_at: now,
        updated_at: now,
        is_deleted: false,
        message_count: 0,
    };
    state
        .store
        .upsert_session(&sess)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok((StatusCode::CREATED, Json(sess)))
}

pub async fn list_sessions(
    State(state): State<AppState>,
    PatientUser(user): PatientUser,
) -> Result<impl IntoResponse, ApiError> {
    let mut sessions = state
        .store
        .list_user_sessions(&user.id)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    for s in &mut sessions {
        s.message_count = state
            .store
            .list_session_messages(&s.id)
            .map(|m| m.len())
            .unwrap_or(0);
    }
    Ok(Json(json!({
        "items": sessions,
        "has_more": false,
        "next_cursor": serde_json::Value::Null
    })))
}

pub async fn get_session(
    State(state): State<AppState>,
    PatientUser(user): PatientUser,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let sess = state
        .store
        .get_session(&id)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .filter(|s| !s.is_deleted)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Sesi tidak ditemukan."))?;
    if sess.user_id != user.id {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Akses Ditolak: Isolasi data klinis antar-pasien.",
        ));
    }
    let messages = state
        .store
        .list_session_messages(&sess.id)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({
        "id": sess.id,
        "title": sess.title,
        "created_at": sess.created_at,
        "updated_at": sess.updated_at,
        "messages": messages
    })))
}

pub async fn delete_session(
    State(state): State<AppState>,
    PatientUser(user): PatientUser,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let mut sess = state
        .store
        .get_session(&id)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Sesi tidak ditemukan."))?;
    if sess.user_id != user.id {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Akses ditolak."));
    }
    sess.is_deleted = true;
    sess.updated_at = Utc::now();
    let _ = state.store.upsert_session(&sess);
    Ok(Json(json!({ "status": "success", "deleted_id": id })))
}

async fn execute_chat_turn(
    state: &AppState,
    user_opt: Option<&rsukt_core::User>,
    req: &ChatMsgReq,
) -> Result<(rsukt_agent::AgentTurnResponse, String), ApiError> {
    if !state.config.chat_enabled {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Layanan konsultasi AI sedang dalam pemeliharaan berkala.",
        ));
    }
    let tier = tier_for_authenticated(user_opt.map(|u| u.is_active).unwrap_or(false));
    let clean = req.content.trim();
    if clean.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Pesan konsultasi tidak boleh kosong.",
        ));
    }
    if clean.chars().count() > tier.max_chars {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!(
                "Panjang pesan melebihi batas untuk {} (maksimum {} karakter).",
                tier.tier_name, tier.max_chars
            ),
        ));
    }
    if let Some(inj) = evaluate_prompt_injection(clean) {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, inj));
    }

    let rate_key = user_opt
        .map(|u| format!("auth_{}", u.id))
        .unwrap_or_else(|| "guest_anon".to_string());
    if let Err(retry) = state
        .chat_limiter
        .check_and_hit(&rate_key, tier.rate_limit_per_hour)
    {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            format!("Batas frekuensi pesan tercapai. Tunggu {} detik.", retry),
        ));
    }

    let mut requested_mode = req
        .reasoning_mode
        .as_deref()
        .unwrap_or("thinking")
        .to_lowercase();
    if !tier.allow_thinking && requested_mode == "thinking" {
        requested_mode = "fast".to_string();
    }

    let (profile, history, session_summary, memories) = if let Some(u) = user_opt {
        if let Some(existing_sess) = state
            .store
            .get_session(&req.session_id)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        {
            if existing_sess.user_id != u.id {
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    "Akses Ditolak: Isolasi data klinis antar-pasien dilanggar.",
                ));
            }
        }
        let prof = state.store.get_or_create_profile(u).ok();
        let msgs = state
            .store
            .list_session_messages(&req.session_id)
            .unwrap_or_default();
        let summary = build_rolling_summary(&msgs);
        let mems = state
            .store
            .list_user_memories(&u.id, true)
            .unwrap_or_default();
        (prof, msgs, summary, mems)
    } else {
        (None, Vec::new(), None, Vec::new())
    };

    let rag = state.rag.read().expect("rag rwlock").clone();
    let graph = state.graph.read().expect("graph rwlock").clone();
    let brain = state.brain.read().expect("brain rwlock").clone();
    let rlhf = state.rlhf.read().expect("rlhf rwlock").clone();

    let agent_res = ClinicalAgentOrchestrator::process_turn(
        AgentTurnInput {
            user_query: clean,
            requested_mode: &requested_mode,
            current_user: user_opt,
            profile: profile.as_ref(),
            session_history: &history,
            session_summary: session_summary.as_deref(),
            patient_memories: &memories,
        },
        &rag,
        &graph,
        &brain,
        &state.llm,
        &rlhf,
    )
    .await;

    let masked = mask_pii(clean);
    let mut asst_id = format!("guest-asst-{}", Utc::now().timestamp_millis());

    if let Some(u) = user_opt {
        let now = Utc::now();
        let mut sess = state
            .store
            .get_session(&req.session_id)
            .ok()
            .flatten()
            .unwrap_or_else(|| ChatSession {
                id: req.session_id.clone(),
                user_id: u.id.clone(),
                title: clean.chars().take(45).collect(),
                summary: None,
                created_at: now,
                updated_at: now,
                is_deleted: false,
                message_count: 0,
            });
        sess.summary = session_summary.or(sess.summary);
        sess.updated_at = now;
        let _ = state.store.upsert_session(&sess);

        let usr_msg = ChatMessage {
            id: Uuid::new_v4().to_string(),
            session_id: sess.id.clone(),
            sender_role: "user".to_string(),
            content: masked.clone(),
            evidence_context: None,
            citations: None,
            triage_department: None,
            safety_alert: false,
            model_used: None,
            created_at: now,
        };
        let asst_msg = ChatMessage {
            id: Uuid::new_v4().to_string(),
            session_id: sess.id.clone(),
            sender_role: "assistant".to_string(),
            content: agent_res.content.clone(),
            evidence_context: Some(agent_res.evidence_context.clone()),
            citations: Some(agent_res.citations.clone()),
            triage_department: Some(agent_res.triage_department.clone()),
            safety_alert: agent_res.safety_alert,
            model_used: Some(agent_res.model_used.clone()),
            created_at: Utc::now(),
        };
        asst_id = asst_msg.id.clone();
        let _ = state.store.add_message(&usr_msg);
        let _ = state.store.add_message(&asst_msg);

        for cand in extract_memories_from_turn(&masked, &agent_res.triage_department) {
            let _ = state.store.upsert_memory(
                &u.id,
                cand.category,
                &cand.memory_key,
                &cand.content,
                Some(sess.id.clone()),
                None,
            );
        }
    }

    Ok((agent_res, asst_id))
}

pub async fn post_message(
    State(state): State<AppState>,
    OptionalPatientUser(user_opt): OptionalPatientUser,
    Json(req): Json<ChatMsgReq>,
) -> Result<impl IntoResponse, ApiError> {
    let (res, asst_id) = execute_chat_turn(&state, user_opt.as_ref(), &req).await?;
    Ok(Json(json!({
        "id": asst_id,
        "session_id": req.session_id,
        "sender_role": "assistant",
        "content": res.content,
        "evidence_context": res.evidence_context,
        "citations": res.citations,
        "triage_department": res.triage_department,
        "triage_decision": res.triage_decision,
        "safety_alert": res.safety_alert,
        "model_used": res.model_used,
        "reasoning_mode": res.reasoning_mode,
        "scanning_deteksi_bahasa": res.scanning_deteksi_bahasa,
        "tool_traces": res.tool_traces,
        "created_at": Utc::now().to_rfc3339()
    })))
}

pub async fn stream_message(
    State(state): State<AppState>,
    OptionalPatientUser(user_opt): OptionalPatientUser,
    Json(req): Json<ChatMsgReq>,
) -> Result<Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let (res, asst_id) = execute_chat_turn(&state, user_opt.as_ref(), &req).await?;
    let words: Vec<String> = res.content.split(' ').map(|w| format!("{} ", w)).collect();
    let mut chunks: Vec<String> = words.chunks(5).map(|c| c.join("")).collect();
    if chunks.is_empty() {
        chunks.push(res.content.clone());
    }

    let start_evt = Event::default().data(
        json!({
            "type": "start",
            "message_id": asst_id,
            "session_id": req.session_id
        })
        .to_string(),
    );

    let done_evt = Event::default().data(
        json!({
            "type": "done",
            "message_id": asst_id,
            "session_id": req.session_id,
            "triage_department": res.triage_department,
            "triage_decision": res.triage_decision,
            "safety_alert": res.safety_alert,
            "model_used": res.model_used,
            "reasoning_mode": res.reasoning_mode,
            "citations": res.citations,
            "scanning_deteksi_bahasa": res.scanning_deteksi_bahasa,
            "tool_traces": res.tool_traces
        })
        .to_string(),
    );

    let mut events = Vec::with_capacity(chunks.len() + 2);
    events.push(Ok(start_evt));
    for chunk in chunks {
        events.push(Ok(Event::default().data(
            json!({ "type": "token", "token": chunk }).to_string(),
        )));
    }
    events.push(Ok(done_evt));

    let s = stream::iter(events);
    Ok(Sse::new(s).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keep-alive"),
    ))
}

pub async fn quota_status(
    State(state): State<AppState>,
    PatientUser(user): PatientUser,
) -> impl IntoResponse {
    let sessions = state.store.list_user_sessions(&user.id).unwrap_or_default();
    let count: usize = sessions
        .iter()
        .map(|s| {
            state
                .store
                .list_session_messages(&s.id)
                .map(|m| m.iter().filter(|x| x.sender_role == "assistant").count())
                .unwrap_or(0)
        })
        .sum();
    Json(json!({
        "quota_used": count,
        "quota_max": serde_json::Value::Null,
        "unlimited": true,
        "policy": "Unlimited Clinical AI (Rust Fullstack Native)",
        "referral_info": {
            "emergency_phone": "119",
            "hospital_name": "Rumah Sakit Umum Kota Terpadu (RSUKT)"
        }
    }))
}

pub async fn submit_feedback(
    State(state): State<AppState>,
    PatientUser(user): PatientUser,
    Json(req): Json<FeedbackReq>,
) -> Result<impl IntoResponse, ApiError> {
    let fb_type = req.feedback_type.to_uppercase();
    if fb_type != "LIKE" && fb_type != "DISLIKE" {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "feedback_type harus LIKE atau DISLIKE.",
        ));
    }
    let positive = fb_type == "LIKE";
    let reward_rate: f64 = if positive { 0.0175 } else { -0.0074 };
    let base_score: f64 = 0.50;
    let adjusted_score = (base_score * (1.0_f64 + reward_rate)).clamp(0.0, 1.0);

    {
        let mut rlhf = state.rlhf.write().expect("rlhf rwlock");
        rlhf.record_feedback("thinking", positive);
    }
    {
        let mut rag = state.rag.write().expect("rag rwlock");
        rag.stdp.apply_rlhf(positive);
    }

    let fb = FeedbackRecord {
        id: Uuid::new_v4().to_string(),
        user_id: user.id.clone(),
        session_id: req.session_id,
        message_id: req.message_id.clone(),
        feedback_type: fb_type.clone(),
        reward_rate,
        base_score,
        adjusted_score,
        model_version: Some("rsukt-rust-agent-v2.0".to_string()),
        notes: req
            .notes
            .or(req.improvement_category),
        created_at: Utc::now(),
    };
    let _ = state.store.save_feedback(&fb);
    let _ = state.store.record_audit(
        Some(user.id),
        &format!("RLHF_{}_SIGNAL", fb_type),
        "CHAT_MESSAGE",
        Some(req.message_id),
        "SUCCESS",
        None,
        fb.notes.clone(),
    );

    Ok(Json(json!({
        "status": "success",
        "message": "Terima kasih atas masukan Anda. Penilaian dicatat untuk kalibrasi RLHF & STDP.",
        "feedback_id": fb.id,
        "feedback_type": fb.feedback_type
    })))
}

pub async fn get_citation(
    State(state): State<AppState>,
    PatientUser(_): PatientUser,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let rag = state.rag.read().expect("rag rwlock");
    let rec = rag
        .get_chunk_by_id(&id)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Sitasi tidak ditemukan."))?;
    Ok(Json(json!({
        "valid": true,
        "chunk_id": rec.id,
        "doc_id": rec.dataset_id,
        "department": rec.annotation_label,
        "source_file": rec.source_file,
        "checksum": rec.checksum,
        "content_excerpt": rec.content_text
    })))
}

pub async fn upgrade_session(
    State(state): State<AppState>,
    PatientUser(user): PatientUser,
    Json(req): Json<UpgradeReq>,
) -> Result<impl IntoResponse, ApiError> {
    let now = Utc::now();
    let title = req
        .messages
        .first()
        .map(|m| m.content.chars().take(40).collect::<String>())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Konsultasi Klinis (Riwayat Tamu)".to_string());
    let sess = ChatSession {
        id: Uuid::new_v4().to_string(),
        user_id: user.id,
        title: title.clone(),
        summary: None,
        created_at: now,
        updated_at: now,
        is_deleted: false,
        message_count: req.messages.len(),
    };
    let _ = state.store.upsert_session(&sess);
    for m in req.messages {
        if !m.content.trim().is_empty() {
            let role = m.sender.or(m.sender_role).unwrap_or_else(|| "user".into());
            let _ = state.store.add_message(&ChatMessage {
                id: Uuid::new_v4().to_string(),
                session_id: sess.id.clone(),
                sender_role: role,
                content: m.content,
                evidence_context: None,
                citations: None,
                triage_department: None,
                safety_alert: false,
                model_used: None,
                created_at: Utc::now(),
            });
        }
    }
    Ok(Json(json!({
        "status": "success",
        "session_id": sess.id,
        "title": title,
        "message": "Riwayat percakapan tamu berhasil disinkronkan ke akun Anda."
    })))
}

pub async fn list_memories(
    State(state): State<AppState>,
    PatientUser(user): PatientUser,
) -> Result<impl IntoResponse, ApiError> {
    let items = state
        .store
        .list_user_memories(&user.id, false)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let rlhf = state.rlhf.read().expect("rlhf rwlock");
    let active_count = items.iter().filter(|m| m.is_active).count();
    Ok(Json(json!({
        "items": items,
        "total": items.len(),
        "active_count": active_count,
        "personalization": {
            "preferred_style": rlhf.preferred_style_label(),
            "rlhf_feedback_count": rlhf.fast_count + rlhf.thinking_count
        }
    })))
}

pub async fn create_memory(
    State(state): State<AppState>,
    PatientUser(user): PatientUser,
    Json(req): Json<MemoryCreateReq>,
) -> Result<impl IntoResponse, ApiError> {
    let safe = mask_pii(req.content.trim());
    if safe.chars().count() < 2 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Konten memori minimal 2 karakter.",
        ));
    }
    let key = format!("manual:{}", Uuid::new_v4());
    let item = state
        .store
        .upsert_memory(
            &user.id,
            &req.category,
            &key,
            &safe,
            None,
            Some(req.is_pinned.unwrap_or(true)),
        )
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "status": "success", "item": item })))
}

pub async fn patch_memory(
    State(state): State<AppState>,
    PatientUser(user): PatientUser,
    Path(id): Path<String>,
    Json(req): Json<MemoryPatchReq>,
) -> Result<impl IntoResponse, ApiError> {
    let mut item = state
        .store
        .get_memory(&id)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .filter(|m| m.user_id == user.id)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Catatan memori tidak ditemukan."))?;
    if let Some(c) = req.category {
        item.category = c;
    }
    if let Some(txt) = req.content {
        item.content = mask_pii(txt.trim());
    }
    if let Some(p) = req.is_pinned {
        item.is_pinned = p;
    }
    if let Some(a) = req.is_active {
        item.is_active = a;
    }
    item.updated_at = Utc::now();
    let _ = state.store.save_memory(&item);
    Ok(Json(json!({ "status": "success", "item": item })))
}

pub async fn delete_memory(
    State(state): State<AppState>,
    PatientUser(user): PatientUser,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let ok = state
        .store
        .delete_memory(&user.id, &id)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if !ok {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "Catatan memori tidak ditemukan.",
        ));
    }
    Ok(Json(json!({ "status": "success", "deleted_id": id })))
}

pub async fn clear_memories(
    State(state): State<AppState>,
    PatientUser(user): PatientUser,
) -> Result<impl IntoResponse, ApiError> {
    let count = state
        .store
        .clear_user_memories(&user.id)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "status": "success", "deleted_count": count })))
}

pub async fn wellness_recommendations(
    State(state): State<AppState>,
    PatientUser(user): PatientUser,
    req_opt: Option<Json<LifestyleReq>>,
) -> Result<impl IntoResponse, ApiError> {
    let profile = state.store.get_or_create_profile(&user).ok();
    let lifestyle = match req_opt {
        Some(Json(r)) => Lifestyle {
            activity: r.activity,
            sleep_hours: r.sleep_hours,
            water_glasses: r.water_glasses,
            height_cm: r.height_cm,
            weight_kg: r.weight_kg,
            smoker: r.smoker,
        },
        None => Lifestyle::default(),
    };
    let result = build_recommendations(
        profile.as_ref().and_then(|p| p.age),
        profile.as_ref().and_then(|p| p.gender.as_deref()),
        profile.as_ref().and_then(|p| p.blood_type.as_deref()),
        profile
            .as_ref()
            .and_then(|p| p.medical_history_summary.as_deref()),
        &lifestyle,
    );
    let _ = state.store.record_audit(
        Some(user.id),
        "WELLNESS_RECOMMENDATIONS",
        "PATIENT_PROFILE",
        None,
        "SUCCESS",
        None,
        Some(r#"{"llm_used":false}"#.to_string()),
    );
    Ok(Json(result))
}
