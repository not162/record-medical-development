use axum::{
    extract::State,
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::IntoResponse,
    Json,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use chrono::{Duration, NaiveDate, Utc};
use rand::Rng;
use rsukt_core::{
    age_on, owasp_scan_registration, today_wib, User, UserRole, RESERVED_ADMIN_USERNAMES,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::security::{
    create_jwt, hash_password, verify_password, ApiError, AuthUser, DUMMY_PASSWORD_HASH,
};
use crate::storage::{ResetCodeEntry, StoredProfile};
use crate::AppState;

const BLOOD_TYPES: &[&str] = &["A+", "A-", "B+", "B-", "AB+", "AB-", "O+", "O-"];
const PHOTO_MAX_BYTES: usize = 300 * 1024;

#[derive(Debug, Deserialize)]
pub struct RegisterReq {
    pub username: String,
    pub email: String,
    pub password: String,
    pub full_name: Option<String>,
    pub birth_date: Option<NaiveDate>,
    pub blood_type: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct LoginReq {
    pub username_or_email: String,
    pub password: String,
    pub remember: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct ProfileUpdateReq {
    pub full_name: Option<String>,
    pub birth_date: Option<NaiveDate>,
    pub blood_type: Option<String>,
    pub gender: Option<String>,
    pub medical_history_summary: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct PhotoReq {
    pub data_url: String,
}

#[derive(Debug, Deserialize)]
pub struct ForgotPasswordReq {
    pub username_or_email: String,
}

#[derive(Debug, Deserialize)]
pub struct ResetPasswordReq {
    pub username_or_email: String,
    pub token_or_code: String,
    pub new_password: String,
    pub confirm_password: String,
}

#[derive(Debug, Serialize)]
pub struct UserOut {
    pub id: String,
    pub username: String,
    pub email: String,
    pub full_name: Option<String>,
    pub role: String,
    pub is_active: bool,
    pub created_at: String,
}

impl From<&User> for UserOut {
    fn from(u: &User) -> Self {
        Self {
            id: u.id.clone(),
            username: u.username.clone(),
            email: u.email.clone(),
            full_name: u.full_name.clone(),
            role: u.role.as_str().to_string(),
            is_active: u.is_active,
            created_at: u.created_at.to_rfc3339(),
        }
    }
}

fn validate_birth_date(bd: NaiveDate) -> Result<(), ApiError> {
    let today = today_wib();
    if bd > today {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Tanggal lahir tidak boleh di masa depan.",
        ));
    }
    if let Some(d) = age_on(bd, today) {
        if d.years > 130 {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Tanggal lahir tidak valid (usia > 130 tahun).",
            ));
        }
    }
    Ok(())
}

pub async fn register(
    State(state): State<AppState>,
    Json(req): Json<RegisterReq>,
) -> Result<impl IntoResponse, ApiError> {
    let clean_username = req.username.trim().to_lowercase();
    let clean_email = req.email.trim().to_lowercase();

    if clean_username.len() < 3 || clean_username.len() > 30 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Username harus 3–30 karakter.",
        ));
    }
    if RESERVED_ADMIN_USERNAMES.contains(&clean_username.as_str()) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Nama pengguna ini dicadangkan khusus untuk administrator sistem.",
        ));
    }
    if !clean_email.contains('@') || !clean_email.contains('.') {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Format email tidak valid.",
        ));
    }
    if req.password.len() < 8 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Kata sandi minimal 8 karakter.",
        ));
    }

    if let Err(threats) =
        owasp_scan_registration(&clean_username, &clean_email, req.full_name.as_deref().unwrap_or(""))
    {
        let _ = state.store.record_audit(
            None,
            "SECURITY_ALERT_INJECTION_BLOCKED",
            "USER_REGISTRATION",
            Some(clean_username.clone()),
            "BLOCKED",
            None,
            Some(format!("OWASP threats detected: {:?}", threats)),
        );
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("Registrasi Ditolak: Terdeteksi potensi injection ({}).", threats.join(", ")),
        ));
    }

    if let Some(_) = state
        .store
        .find_user_by_login(&clean_username)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Akun dengan username atau email tersebut sudah terdaftar.",
        ));
    }
    if let Some(_) = state
        .store
        .find_user_by_login(&clean_email)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Akun dengan username atau email tersebut sudah terdaftar.",
        ));
    }

    if let Some(bd) = req.birth_date {
        validate_birth_date(bd)?;
    }
    if let Some(bt) = req.blood_type.as_deref() {
        if !BLOOD_TYPES.contains(&bt) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "Golongan darah tidak valid.",
            ));
        }
    }

    let hashed = hash_password(&req.password)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let now = Utc::now();
    let user = User {
        id: Uuid::new_v4().to_string(),
        username: clean_username,
        email: clean_email,
        hashed_password: hashed,
        full_name: req.full_name.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
        role: UserRole::User,
        is_active: true,
        created_at: now,
        updated_at: now,
    };
    state
        .store
        .create_user(&user)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let profile = StoredProfile {
        id: Uuid::new_v4().to_string(),
        user_id: user.id.clone(),
        nik_anonymized: None,
        birth_date: req.birth_date,
        age: req.birth_date.and_then(|bd| age_on(bd, today_wib())).map(|d| d.years),
        gender: None,
        blood_type: req.blood_type,
        medical_history_summary: None,
        clinical_locked_at: None,
        photo_data_url: None,
        is_verified: false,
        created_at: now,
        updated_at: now,
    };
    let _ = state.store.save_stored_profile(&profile);
    let _ = state.store.record_audit(
        Some(user.id.clone()),
        "USER_REGISTRATION",
        "USER",
        Some(user.id.clone()),
        "SUCCESS",
        None,
        Some(format!("Pendaftaran akun baru '{}' (USER)", user.username)),
    );

    Ok((StatusCode::CREATED, Json(UserOut::from(&user))))
}

pub async fn login(
    State(state): State<AppState>,
    Json(req): Json<LoginReq>,
) -> Result<impl IntoResponse, ApiError> {
    let target = req.username_or_email.trim().to_lowercase();
    if let Err(retry) = state.login_limiter.check_and_hit(&format!("login|{}", target), 30) {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            format!("Terlalu banyak percobaan login. Coba lagi dalam {} detik.", retry),
        ));
    }

    let user_opt = state
        .store
        .find_user_by_login(&target)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let hash_to_check = user_opt
        .as_ref()
        .map(|u| u.hashed_password.as_str())
        .unwrap_or(DUMMY_PASSWORD_HASH.as_str());
    let valid_pw = verify_password(&req.password, hash_to_check);

    let Some(user) = user_opt.filter(|_| valid_pw) else {
        let _ = state.store.record_audit(
            None,
            "USER_LOGIN_FAILED",
            "AUTH",
            Some(target),
            "FAILURE",
            None,
            Some("Percobaan login gagal: Kredensial tidak valid.".to_string()),
        );
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "Email atau kata sandi salah.",
        ));
    };

    if !user.is_active {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Akun pengguna dinonaktifkan oleh administrator.",
        ));
    }

    let expire_mins = if req.remember.unwrap_or(true) {
        state.config.jwt_expire_minutes
    } else {
        120
    };
    let token = create_jwt(&user, &state.config.jwt_secret, expire_mins);
    let _ = state.store.record_audit(
        Some(user.id.clone()),
        "USER_LOGIN_SUCCESS",
        "AUTH",
        Some(user.id.clone()),
        "SUCCESS",
        None,
        Some(format!("Login berhasil untuk peran '{}'", user.role.as_str())),
    );

    let max_age = expire_mins * 60;
    let cookie = format!(
        "rsukt_token={}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}{}",
        token,
        max_age,
        if state.config.is_production { "; Secure" } else { "" }
    );
    let mut headers = HeaderMap::new();
    if let Ok(val) = HeaderValue::from_str(&cookie) {
        headers.insert(header::SET_COOKIE, val);
    }

    let body = json!({
        "access_token": token,
        "token_type": "bearer",
        "user_id": user.id,
        "username": user.username,
        "email": user.email,
        "role": user.role.as_str(),
        "full_name": user.full_name,
    });

    Ok((StatusCode::OK, headers, Json(body)))
}

pub async fn logout(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
) -> Result<impl IntoResponse, ApiError> {
    let _ = state.store.record_audit(
        Some(user.id),
        "USER_LOGOUT",
        "AUTH",
        None,
        "SUCCESS",
        None,
        Some("Sesi logout pengguna.".to_string()),
    );
    let mut headers = HeaderMap::new();
    headers.insert(
        header::SET_COOKIE,
        HeaderValue::from_static("rsukt_token=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0"),
    );
    Ok((
        StatusCode::OK,
        headers,
        Json(json!({ "message": "Logout berhasil." })),
    ))
}

pub async fn me(AuthUser(user): AuthUser) -> impl IntoResponse {
    Json(UserOut::from(&user))
}

pub async fn get_profile(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
) -> Result<impl IntoResponse, ApiError> {
    let profile = state
        .store
        .get_or_create_profile(&user)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(profile))
}

pub async fn update_profile(
    State(state): State<AppState>,
    AuthUser(mut user): AuthUser,
    Json(req): Json<ProfileUpdateReq>,
) -> Result<impl IntoResponse, ApiError> {
    let _ = state
        .store
        .get_or_create_profile(&user)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let mut stored = state
        .store
        .get_stored_profile(&user.id)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Profil tidak ditemukan"))?;

    let mut changed = Vec::new();
    if let Some(bd) = req.birth_date {
        if stored.birth_date.is_some() && stored.birth_date != Some(bd) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "Tanggal lahir ditetapkan saat registrasi dan tidak dapat diubah.",
            ));
        }
        validate_birth_date(bd)?;
        if stored.birth_date.is_none() {
            stored.birth_date = Some(bd);
            changed.push("birth_date");
        }
    }
    if let Some(bt) = req.blood_type.as_deref() {
        if !BLOOD_TYPES.contains(&bt) {
            return Err(ApiError::new(StatusCode::BAD_REQUEST, "Golongan darah tidak valid."));
        }
        if stored.blood_type.is_some() && stored.blood_type.as_deref() != Some(bt) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "Golongan darah ditetapkan saat registrasi dan tidak dapat diubah.",
            ));
        }
        if stored.blood_type.is_none() {
            stored.blood_type = Some(bt.to_string());
            changed.push("blood_type");
        }
    }

    let wants_gender = req
        .gender
        .as_deref()
        .map(|g| !g.trim().is_empty() && stored.gender.as_deref() != Some(g.trim()))
        .unwrap_or(false);
    let wants_hist = req
        .medical_history_summary
        .as_deref()
        .map(|h| stored.medical_history_summary.as_deref() != Some(h.trim()))
        .unwrap_or(false);

    if wants_gender || wants_hist {
        if stored.clinical_locked_at.is_some() {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "Data klinis rahasia hanya dapat disimpan satu kali dan sudah terkunci.",
            ));
        }
        if let Some(g) = req.gender.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            stored.gender = Some(g.to_string());
            changed.push("gender");
        }
        if let Some(h) = req.medical_history_summary.as_deref().map(str::trim) {
            stored.medical_history_summary = Some(h.to_string());
            changed.push("medical_history_summary");
        }
        stored.clinical_locked_at = Some(Utc::now());
    }

    if let Some(fn_val) = req.full_name {
        let trimmed = fn_val.trim().to_string();
        if user.full_name.as_deref() != Some(trimmed.as_str()) {
            user.full_name = if trimmed.is_empty() { None } else { Some(trimmed) };
            user.updated_at = Utc::now();
            let _ = state.store.update_user(&user);
            changed.push("full_name");
        }
    }

    if !changed.is_empty() {
        stored.updated_at = Utc::now();
        let _ = state.store.save_stored_profile(&stored);
        let _ = state.store.record_audit(
            Some(user.id.clone()),
            "PROFILE_UPDATE",
            "PATIENT_PROFILE",
            Some(user.id.clone()),
            "SUCCESS",
            None,
            Some(json!({ "fields": changed }).to_string()),
        );
    }

    let hydrated = crate::storage::RedbStore::hydrate_profile(&stored, &user);
    Ok(Json(hydrated))
}

pub async fn upload_photo(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Json(req): Json<PhotoReq>,
) -> Result<impl IntoResponse, ApiError> {
    let trimmed = req.data_url.trim();
    let (kind, b64) = if let Some(rest) = trimmed.strip_prefix("data:image/jpeg;base64,") {
        ("jpeg", rest)
    } else if let Some(rest) = trimmed.strip_prefix("data:image/png;base64,") {
        ("png", rest)
    } else if let Some(rest) = trimmed.strip_prefix("data:image/webp;base64,") {
        ("webp", rest)
    } else {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Format foto harus JPEG, PNG, atau WebP.",
        ));
    };

    let raw = STANDARD
        .decode(b64)
        .map_err(|_| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Data foto rusak."))?;
    if raw.len() > PHOTO_MAX_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Ukuran foto maksimal 300 KB.",
        ));
    }
    let valid_magic = match kind {
        "jpeg" => raw.starts_with(b"\xff\xd8\xff"),
        "png" => raw.starts_with(b"\x89PNG\r\n\x1a\n"),
        "webp" => raw.len() >= 12 && raw.starts_with(b"RIFF") && &raw[8..12] == b"WEBP",
        _ => false,
    };
    if !valid_magic {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Isi file tidak sesuai format gambar.",
        ));
    }

    let _ = state.store.get_or_create_profile(&user);
    let mut stored = state
        .store
        .get_stored_profile(&user.id)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Profil tidak ditemukan"))?;
    stored.photo_data_url = Some(format!("data:image/{};base64,{}", kind, STANDARD.encode(&raw)));
    stored.updated_at = Utc::now();
    let _ = state.store.save_stored_profile(&stored);

    Ok(Json(crate::storage::RedbStore::hydrate_profile(&stored, &user)))
}

pub async fn delete_photo(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
) -> Result<impl IntoResponse, ApiError> {
    let mut stored = state
        .store
        .get_stored_profile(&user.id)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Profil tidak ditemukan"))?;
    stored.photo_data_url = None;
    stored.updated_at = Utc::now();
    let _ = state.store.save_stored_profile(&stored);
    Ok(Json(crate::storage::RedbStore::hydrate_profile(&stored, &user)))
}

pub async fn forgot_password(
    State(state): State<AppState>,
    Json(req): Json<ForgotPasswordReq>,
) -> Result<impl IntoResponse, ApiError> {
    let target = req.username_or_email.trim().to_lowercase();
    let generic = json!({
        "status": "success",
        "message": "Jika akun terdaftar, instruksi atau kode pemulihan kata sandi telah diterbitkan."
    });

    let Some(user) = state
        .store
        .find_user_by_login(&target)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    else {
        return Ok(Json(generic));
    };

    let code_num: u32 = rand::thread_rng().gen_range(100_000..999_999);
    let code = format!("{}", code_num);
    let mut hasher = Sha256::new();
    hasher.update(code.as_bytes());
    let code_hash = format!("{:x}", hasher.finalize());

    let _ = state.store.save_reset_code(&ResetCodeEntry {
        user_id: user.id.clone(),
        code_hash,
        expires_at: Utc::now() + Duration::minutes(15),
    });
    let _ = state.store.record_audit(
        Some(user.id),
        "FORGOT_PASSWORD_REQUESTED",
        "AUTH",
        Some(user.username),
        "SUCCESS",
        None,
        None,
    );

    if state.config.is_production {
        Ok(Json(generic))
    } else {
        Ok(Json(json!({
            "status": "success",
            "message": "Kode pemulihan berhasil diterbitkan (mode pengembangan).",
            "verification_code": code
        })))
    }
}

pub async fn reset_password(
    State(state): State<AppState>,
    Json(req): Json<ResetPasswordReq>,
) -> Result<impl IntoResponse, ApiError> {
    if req.new_password != req.confirm_password {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Konfirmasi kata sandi tidak cocok.",
        ));
    }
    if req.new_password.len() < 8 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Kata sandi baru minimal 8 karakter.",
        ));
    }

    let target = req.username_or_email.trim().to_lowercase();
    let mut user = state
        .store
        .find_user_by_login(&target)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "Kode verifikasi pemulihan tidak sah atau telah kadaluarsa.",
            )
        })?;

    let entry = state
        .store
        .get_reset_code(&user.id)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "Kode verifikasi pemulihan tidak sah atau telah kadaluarsa.",
            )
        })?;

    let mut hasher = Sha256::new();
    hasher.update(req.token_or_code.trim().as_bytes());
    let given_hash = format!("{:x}", hasher.finalize());

    if entry.expires_at < Utc::now() || entry.code_hash != given_hash {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Kode verifikasi pemulihan tidak sah atau telah kadaluarsa.",
        ));
    }

    user.hashed_password = hash_password(&req.new_password)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    user.updated_at = Utc::now();
    let _ = state.store.update_user(&user);
    let _ = state.store.delete_reset_code(&user.id);
    let _ = state.store.record_audit(
        Some(user.id),
        "PASSWORD_RESET_SUCCESS",
        "AUTH",
        Some(user.username),
        "SUCCESS",
        None,
        None,
    );

    Ok(Json(json!({
        "status": "success",
        "message": "Kata sandi Anda berhasil diperbarui."
    })))
}

pub async fn erase_patient_history(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
) -> Result<impl IntoResponse, ApiError> {
    let (sessions_deleted, memories_deleted) = state
        .store
        .erase_user_clinical_history(&user.id)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let _ = state.store.record_audit(
        Some(user.id),
        "UU_PDP_RIGHT_TO_ERASURE",
        "PATIENT_DATA",
        None,
        "SUCCESS",
        None,
        Some(format!(
            "Penghapusan permanen {} sesi dan {} memori klinis",
            sessions_deleted, memories_deleted
        )),
    );
    Ok(Json(json!({
        "status": "success",
        "sessions_deleted": sessions_deleted,
        "memories_deleted": memories_deleted,
        "message": "Seluruh riwayat anamnesis dan memori klinis Anda telah dihapus permanen sesuai UU PDP No. 27/2022."
    })))
}
