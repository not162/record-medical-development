use chrono::{DateTime, Datelike, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

/// Canonical user roles matching RSUKT server-side RBAC rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum UserRole {
    User,
    Admin,
    Researcher,
}

impl UserRole {
    /// Normalizes legacy role aliases (e.g., `ADMIN_PERISET`, `SUPERADMIN`) into canonical roles.
    pub fn parse_normalized(raw: &str) -> Self {
        match raw.trim().to_uppercase().as_str() {
            "RESEARCHER" | "ADMIN_PERISET" | "SUPERADMIN" => Self::Researcher,
            "ADMIN" => Self::Admin,
            _ => Self::User,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::User => "USER",
            Self::Admin => "ADMIN",
            Self::Researcher => "RESEARCHER",
        }
    }

    pub fn label_id(&self) -> &'static str {
        match self {
            Self::User => "Pasien",
            Self::Admin => "Admin Operasional",
            Self::Researcher => "Admin Riset (Superadmin)",
        }
    }

    pub fn is_admin(&self) -> bool {
        matches!(self, Self::Admin | Self::Researcher)
    }

    pub fn is_researcher(&self) -> bool {
        matches!(self, Self::Researcher)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningMode {
    Fast,
    Thinking,
    Auto,
}

impl ReasoningMode {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.unwrap_or("thinking").trim().to_lowercase().as_str() {
            "fast" => Self::Fast,
            "auto" => Self::Auto,
            _ => Self::Thinking,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Fast => "fast",
            Self::Thinking => "thinking",
            Self::Auto => "auto",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TriageDecision {
    Aman,
    RaguWarning,
    Berbahaya,
}

impl TriageDecision {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Aman => "AMAN",
            Self::RaguWarning => "RAGU_WARNING",
            Self::Berbahaya => "BERBAHAYA",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TierLimits {
    pub tier_name: &'static str,
    pub max_chars: usize,
    pub rate_limit_per_hour: usize,
    pub allow_thinking: bool,
    pub is_ephemeral: bool,
}

pub const GUEST_TIER: TierLimits = TierLimits {
    tier_name: "GUEST",
    max_chars: 500,
    rate_limit_per_hour: 10,
    allow_thinking: false,
    is_ephemeral: true,
};

pub const AUTHENTICATED_TIER: TierLimits = TierLimits {
    tier_name: "AUTHENTICATED",
    max_chars: 2000,
    rate_limit_per_hour: 60,
    allow_thinking: true,
    is_ephemeral: false,
};

pub fn tier_for_authenticated(is_active_user: bool) -> TierLimits {
    if is_active_user {
        AUTHENTICATED_TIER
    } else {
        GUEST_TIER
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub username: String,
    pub email: String,
    #[serde(skip_serializing)]
    pub hashed_password: String,
    pub full_name: Option<String>,
    pub role: UserRole,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgeDetail {
    pub years: i32,
    pub months: i32,
    pub days: i32,
    pub as_of: NaiveDate,
}

/// Computes exact calendar age `(years, months, days)` as of `today`.
pub fn age_on(birth: NaiveDate, today: NaiveDate) -> Option<AgeDetail> {
    if birth > today {
        return None;
    }
    let birthday_passed = (today.month(), today.day()) >= (birth.month(), birth.day());
    let years = today.year() - birth.year() - if birthday_passed { 0 } else { 1 };
    let day_passed = today.day() >= birth.day();
    let total_months = (today.year() - birth.year()) * 12 + (today.month() as i32 - birth.month() as i32)
        - if day_passed { 0 } else { 1 };
    let months = total_months.rem_euclid(12);

    let mut anchor_month = today.month() as i32 - if day_passed { 0 } else { 1 };
    let mut anchor_year = today.year();
    if anchor_month < 1 {
        anchor_month += 12;
        anchor_year -= 1;
    }
    let max_dom = days_in_month(anchor_year, anchor_month as u32);
    let anchor_day = birth.day().min(max_dom);
    let anchor = NaiveDate::from_ymd_opt(anchor_year, anchor_month as u32, anchor_day)?;
    let days = (today - anchor).num_days() as i32;

    Some(AgeDetail {
        years,
        months,
        days,
        as_of: today,
    })
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let (ny, nm) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
    NaiveDate::from_ymd_opt(ny, nm, 1)
        .and_then(|d| d.pred_opt())
        .map(|d| d.day())
        .unwrap_or(28)
}

pub fn today_wib() -> NaiveDate {
    let wib_offset = chrono::FixedOffset::east_opt(7 * 3600).expect("valid WIB offset");
    Utc::now().with_timezone(&wib_offset).date_naive()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileLocks {
    pub email: bool,
    pub birth_date: bool,
    pub blood_type: bool,
    pub clinical: bool,
    pub full_name: bool,
    pub photo: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PatientProfile {
    pub id: String,
    pub user_id: String,
    pub email: String,
    pub full_name: Option<String>,
    pub nik_anonymized: Option<String>,
    pub birth_date: Option<NaiveDate>,
    pub age: Option<i32>,
    pub age_detail: Option<AgeDetail>,
    pub gender: Option<String>,
    pub blood_type: Option<String>,
    pub medical_history_summary: Option<String>,
    pub is_verified: bool,
    pub photo_data_url: Option<String>,
    pub locks: ProfileLocks,
    pub clinical_locked_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatSession {
    pub id: String,
    pub user_id: String,
    pub title: String,
    pub summary: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub is_deleted: bool,
    pub message_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Citation {
    pub chunk_id: String,
    pub doc_id: String,
    pub department: String,
    pub title: String,
    pub relevance_score: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvidenceItem {
    pub chunk_id: String,
    pub doc_id: String,
    pub source_file: String,
    pub source_version: String,
    pub department: String,
    pub relevance_score: f64,
    pub approval_status: String,
    pub excerpt: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: String,
    pub session_id: String,
    pub sender_role: String,
    pub content: String,
    pub evidence_context: Option<Vec<EvidenceItem>>,
    pub citations: Option<Vec<Citation>>,
    pub triage_department: Option<String>,
    pub safety_alert: bool,
    pub model_used: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PatientMemoryItem {
    pub id: String,
    pub user_id: String,
    pub category: String,
    pub memory_key: String,
    pub content: String,
    pub source_session_id: Option<String>,
    pub is_pinned: bool,
    pub is_active: bool,
    pub hit_count: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeedbackRecord {
    pub id: String,
    pub user_id: String,
    pub session_id: String,
    pub message_id: String,
    pub feedback_type: String,
    pub reward_rate: f64,
    pub base_score: f64,
    pub adjusted_score: f64,
    pub model_version: Option<String>,
    pub notes: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DatasetRecord {
    pub id: String,
    pub dataset_id: String,
    pub source_file: String,
    pub source_format: String,
    pub source_version: String,
    pub content_text: String,
    pub annotation_label: Option<String>,
    pub access_scope: String,
    pub checksum: String,
    pub approval_status: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphNode {
    pub id: String,
    pub label: String,
    pub node_type: String,
    pub department: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphEdge {
    pub id: i64,
    pub source: String,
    pub target: String,
    pub relation: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditLogEntry {
    pub id: String,
    pub user_id: Option<String>,
    pub action: String,
    pub resource_type: String,
    pub resource_id: Option<String>,
    pub status: String,
    pub ip_address: Option<String>,
    pub details: Option<String>,
    pub created_at: DateTime<Utc>,
}
