use axum::{
    extract::FromRequestParts,
    http::{request::Parts, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use hmac::{Hmac, Mac};
use once_cell::sync::Lazy;
use rsukt_core::{User, UserRole};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::Sha256;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::AppState;

type HmacSha256 = Hmac<Sha256>;

pub static DUMMY_PASSWORD_HASH: Lazy<String> =
    Lazy::new(|| hash_password("dummy-timing-password-rsukt-2026").unwrap_or_default());

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JwtClaims {
    pub sub: String,
    pub username: String,
    pub email: String,
    pub role: String,
    pub iat: i64,
    pub exp: i64,
}

pub fn hash_password(password: &str) -> Result<String, bcrypt::BcryptError> {
    bcrypt::hash(password, 10)
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    bcrypt::verify(password, hash).unwrap_or(false)
}

pub fn create_jwt(user: &User, secret: &str, expire_minutes: i64) -> String {
    let now = chrono::Utc::now().timestamp();
    let claims = JwtClaims {
        sub: user.id.clone(),
        username: user.username.clone(),
        email: user.email.clone(),
        role: user.role.as_str().to_string(),
        iat: now,
        exp: now + expire_minutes * 60,
    };
    let header_b64 = URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256","typ":"JWT"}"#);
    let claims_json = serde_json::to_vec(&claims).unwrap_or_default();
    let payload_b64 = URL_SAFE_NO_PAD.encode(claims_json);
    let signing_input = format!("{}.{}", header_b64, payload_b64);

    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC can take key of any size");
    mac.update(signing_input.as_bytes());
    let sig_b64 = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    format!("{}.{}", signing_input, sig_b64)
}

pub fn verify_jwt(token: &str, secret: &str) -> Result<JwtClaims, &'static str> {
    let mut parts = token.split('.');
    let h = parts.next().ok_or("Format token tidak valid")?;
    let p = parts.next().ok_or("Format token tidak valid")?;
    let s = parts.next().ok_or("Format token tidak valid")?;
    if parts.next().is_some() {
        return Err("Format token tidak valid");
    }

    let signing_input = format!("{}.{}", h, p);
    let sig_bytes = URL_SAFE_NO_PAD.decode(s).map_err(|_| "Signature token rusak")?;
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).map_err(|_| "Konfigurasi kunci tidak valid")?;
    mac.update(signing_input.as_bytes());
    mac.verify_slice(&sig_bytes).map_err(|_| "Token tidak valid")?;

    let payload_bytes = URL_SAFE_NO_PAD.decode(p).map_err(|_| "Payload token rusak")?;
    let claims: JwtClaims =
        serde_json::from_slice(&payload_bytes).map_err(|_| "Klaim token tidak valid")?;
    let now = chrono::Utc::now().timestamp();
    if claims.exp < now {
        return Err("Token telah kadaluarsa. Silakan login kembali.");
    }
    Ok(claims)
}

#[derive(Clone, Default)]
pub struct SlidingRateLimiter {
    buckets: Arc<Mutex<HashMap<String, Vec<Instant>>>>,
}

impl SlidingRateLimiter {
    pub fn check_and_hit(&self, key: &str, limit_per_hour: usize) -> Result<usize, u64> {
        let now = Instant::now();
        let window = Duration::from_secs(3600);
        let mut map = self.buckets.lock().expect("rate limiter mutex poisoned");
        let list = map.entry(key.to_string()).or_default();
        list.retain(|&t| now.duration_since(t) < window);
        if list.len() >= limit_per_hour {
            let oldest = list[0];
            let retry_after = window
                .saturating_sub(now.duration_since(oldest))
                .as_secs()
                .max(1);
            return Err(retry_after);
        }
        list.push(now);
        Ok(limit_per_hour - list.len())
    }
}

pub fn extract_token_from_headers(headers: &HeaderMap) -> Option<String> {
    if let Some(auth_val) = headers.get(axum::http::header::AUTHORIZATION) {
        if let Ok(s) = auth_val.to_str() {
            if let Some(tok) = s.strip_prefix("Bearer ").or_else(|| s.strip_prefix("bearer ")) {
                let t = tok.trim();
                if !t.is_empty() {
                    return Some(t.to_string());
                }
            }
        }
    }
    if let Some(cookie_hdr) = headers.get(axum::http::header::COOKIE) {
        if let Ok(raw) = cookie_hdr.to_str() {
            for part in raw.split(';') {
                let kv = part.trim();
                if let Some(val) = kv.strip_prefix("rsukt_token=") {
                    let v = val.trim();
                    if !v.is_empty() {
                        return Some(v.to_string());
                    }
                }
            }
        }
    }
    None
}

pub struct ApiError {
    pub status: StatusCode,
    pub message: String,
}

impl ApiError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "detail": self.message }))).into_response()
    }
}

pub struct AuthUser(pub User);
pub struct OptionalAuthUser(pub Option<User>);
pub struct PatientUser(pub User);
pub struct OptionalPatientUser(pub Option<User>);
pub struct AdminUser(pub User);
pub struct ResearcherUser(pub User);

async fn resolve_user_from_parts(parts: &Parts, state: &AppState) -> Result<Option<User>, ApiError> {
    let Some(token) = extract_token_from_headers(&parts.headers) else {
        return Ok(None);
    };
    let claims = verify_jwt(&token, &state.config.jwt_secret)
        .map_err(|msg| ApiError::new(StatusCode::UNAUTHORIZED, msg))?;
    let user = state
        .store
        .find_user_by_id(&claims.sub)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "Pengguna tidak ditemukan."))?;
    if !user.is_active {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Akun pengguna dinonaktifkan."));
    }
    Ok(Some(user))
}

impl FromRequestParts<AppState> for OptionalAuthUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        match resolve_user_from_parts(parts, state).await {
            Ok(u) => Ok(OptionalAuthUser(u)),
            Err(_) => Ok(OptionalAuthUser(None)),
        }
    }
}

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let user = resolve_user_from_parts(parts, state)
            .await?
            .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "Not authenticated"))?;
        Ok(AuthUser(user))
    }
}

impl FromRequestParts<AppState> for PatientUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let AuthUser(user) = AuthUser::from_request_parts(parts, state).await?;
        if user.role.is_admin() {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Akses ditolak: demi privasi pasien, akun admin tidak boleh membuka atau memakai percakapan pasien.",
            ));
        }
        Ok(PatientUser(user))
    }
}

impl FromRequestParts<AppState> for OptionalPatientUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        match resolve_user_from_parts(parts, state).await? {
            Some(user) => {
                if user.role.is_admin() {
                    return Err(ApiError::new(
                        StatusCode::FORBIDDEN,
                        "Akses ditolak: demi privasi pasien, akun admin tidak boleh membuka atau memakai percakapan pasien.",
                    ));
                }
                Ok(OptionalPatientUser(Some(user)))
            }
            None => Ok(OptionalPatientUser(None)),
        }
    }
}

impl FromRequestParts<AppState> for AdminUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let AuthUser(user) = AuthUser::from_request_parts(parts, state).await?;
        if !user.role.is_admin() {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Akses ditolak: Operasi ini membutuhkan hak akses admin.",
            ));
        }
        Ok(AdminUser(user))
    }
}

impl FromRequestParts<AppState> for ResearcherUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let AuthUser(user) = AuthUser::from_request_parts(parts, state).await?;
        if user.role != UserRole::Researcher {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Akses ditolak: Operasi ini khusus Admin Riset (RESEARCHER).",
            ));
        }
        Ok(ResearcherUser(user))
    }
}
