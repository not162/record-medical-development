use anyhow::{Context, Result};
use chrono::{DateTime, NaiveDate, Utc};
use redb::{Database, ReadableTable, TableDefinition};
use rsukt_core::{
    age_on, today_wib, AuditLogEntry, ChatMessage, ChatSession, DatasetRecord, FeedbackRecord,
    GraphEdge, GraphNode, PatientMemoryItem, PatientProfile, ProfileLocks, User, UserRole,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;
use uuid::Uuid;

const USERS_TABLE: TableDefinition<&str, &str> = TableDefinition::new("users");
const USERNAME_IDX: TableDefinition<&str, &str> = TableDefinition::new("username_idx");
const EMAIL_IDX: TableDefinition<&str, &str> = TableDefinition::new("email_idx");
const PROFILES_TABLE: TableDefinition<&str, &str> = TableDefinition::new("patient_profiles");
const SESSIONS_TABLE: TableDefinition<&str, &str> = TableDefinition::new("chat_sessions");
const MESSAGES_TABLE: TableDefinition<&str, &str> = TableDefinition::new("chat_messages");
const MEMORIES_TABLE: TableDefinition<&str, &str> = TableDefinition::new("patient_memories");
const FEEDBACK_TABLE: TableDefinition<&str, &str> = TableDefinition::new("feedback_records");
const DATASETS_TABLE: TableDefinition<&str, &str> = TableDefinition::new("dataset_records");
const GRAPH_NODES_TABLE: TableDefinition<&str, &str> = TableDefinition::new("graph_nodes");
const GRAPH_EDGES_TABLE: TableDefinition<&str, &str> = TableDefinition::new("graph_edges");
const AUDIT_LOGS_TABLE: TableDefinition<&str, &str> = TableDefinition::new("audit_logs");
const RESET_CODES_TABLE: TableDefinition<&str, &str> = TableDefinition::new("reset_codes");

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredUser {
    pub id: String,
    pub username: String,
    pub email: String,
    pub hashed_password: String,
    pub full_name: Option<String>,
    pub role: UserRole,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<&User> for StoredUser {
    fn from(u: &User) -> Self {
        Self {
            id: u.id.clone(),
            username: u.username.clone(),
            email: u.email.clone(),
            hashed_password: u.hashed_password.clone(),
            full_name: u.full_name.clone(),
            role: u.role,
            is_active: u.is_active,
            created_at: u.created_at,
            updated_at: u.updated_at,
        }
    }
}

impl From<StoredUser> for User {
    fn from(s: StoredUser) -> Self {
        Self {
            id: s.id,
            username: s.username,
            email: s.email,
            hashed_password: s.hashed_password,
            full_name: s.full_name,
            role: s.role,
            is_active: s.is_active,
            created_at: s.created_at,
            updated_at: s.updated_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredProfile {
    pub id: String,
    pub user_id: String,
    pub nik_anonymized: Option<String>,
    pub birth_date: Option<NaiveDate>,
    pub age: Option<i32>,
    pub gender: Option<String>,
    pub blood_type: Option<String>,
    pub medical_history_summary: Option<String>,
    pub clinical_locked_at: Option<DateTime<Utc>>,
    pub photo_data_url: Option<String>,
    pub is_verified: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResetCodeEntry {
    pub user_id: String,
    pub code_hash: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Clone)]
pub struct RedbStore {
    db: Arc<Database>,
}

impl RedbStore {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("create db dir {}", parent.display()))?;
            }
        }
        let db = Database::create(path)
            .with_context(|| format!("open redb database {}", path.display()))?;

        let write_txn = db.begin_write()?;
        {
            let _ = write_txn.open_table(USERS_TABLE)?;
            let _ = write_txn.open_table(USERNAME_IDX)?;
            let _ = write_txn.open_table(EMAIL_IDX)?;
            let _ = write_txn.open_table(PROFILES_TABLE)?;
            let _ = write_txn.open_table(SESSIONS_TABLE)?;
            let _ = write_txn.open_table(MESSAGES_TABLE)?;
            let _ = write_txn.open_table(MEMORIES_TABLE)?;
            let _ = write_txn.open_table(FEEDBACK_TABLE)?;
            let _ = write_txn.open_table(DATASETS_TABLE)?;
            let _ = write_txn.open_table(GRAPH_NODES_TABLE)?;
            let _ = write_txn.open_table(GRAPH_EDGES_TABLE)?;
            let _ = write_txn.open_table(AUDIT_LOGS_TABLE)?;
            let _ = write_txn.open_table(RESET_CODES_TABLE)?;
        }
        write_txn.commit()?;

        Ok(Self { db: Arc::new(db) })
    }

    fn get_json<T: DeserializeOwned>(&self, table: TableDefinition<&str, &str>, key: &str) -> Result<Option<T>> {
        let txn = self.db.begin_read()?;
        let t = txn.open_table(table)?;
        match t.get(key)? {
            Some(v) => Ok(Some(serde_json::from_str(v.value())?)),
            None => Ok(None),
        }
    }

    fn put_json<T: Serialize>(&self, table: TableDefinition<&str, &str>, key: &str, val: &T) -> Result<()> {
        let s = serde_json::to_string(val)?;
        let txn = self.db.begin_write()?;
        {
            let mut t = txn.open_table(table)?;
            t.insert(key, s.as_str())?;
        }
        txn.commit()?;
        Ok(())
    }

    fn list_all<T: DeserializeOwned>(&self, table: TableDefinition<&str, &str>) -> Result<Vec<T>> {
        let txn = self.db.begin_read()?;
        let t = txn.open_table(table)?;
        let mut out = Vec::new();
        for entry in t.iter()? {
            let (_, val) = entry?;
            if let Ok(item) = serde_json::from_str::<T>(val.value()) {
                out.push(item);
            }
        }
        Ok(out)
    }

    // ---------------- Users ----------------
    pub fn find_user_by_id(&self, id: &str) -> Result<Option<User>> {
        let su: Option<StoredUser> = self.get_json(USERS_TABLE, id)?;
        Ok(su.map(User::from))
    }

    pub fn find_user_by_login(&self, username_or_email: &str) -> Result<Option<User>> {
        let key = username_or_email.trim().to_lowercase();
        let txn = self.db.begin_read()?;
        let uidx = txn.open_table(USERNAME_IDX)?;
        if let Some(id_guard) = uidx.get(key.as_str())? {
            let users = txn.open_table(USERS_TABLE)?;
            if let Some(val) = users.get(id_guard.value())? {
                let su: StoredUser = serde_json::from_str(val.value())?;
                return Ok(Some(User::from(su)));
            }
        }
        let eidx = txn.open_table(EMAIL_IDX)?;
        if let Some(id_guard) = eidx.get(key.as_str())? {
            let users = txn.open_table(USERS_TABLE)?;
            if let Some(val) = users.get(id_guard.value())? {
                let su: StoredUser = serde_json::from_str(val.value())?;
                return Ok(Some(User::from(su)));
            }
        }
        Ok(None)
    }

    pub fn create_user(&self, user: &User) -> Result<()> {
        let uname_key = user.username.trim().to_lowercase();
        let email_key = user.email.trim().to_lowercase();
        let su = StoredUser::from(user);
        let json = serde_json::to_string(&su)?;
        let txn = self.db.begin_write()?;
        {
            let mut users = txn.open_table(USERS_TABLE)?;
            let mut uidx = txn.open_table(USERNAME_IDX)?;
            let mut eidx = txn.open_table(EMAIL_IDX)?;
            users.insert(user.id.as_str(), json.as_str())?;
            uidx.insert(uname_key.as_str(), user.id.as_str())?;
            eidx.insert(email_key.as_str(), user.id.as_str())?;
        }
        txn.commit()?;
        Ok(())
    }

    pub fn update_user(&self, user: &User) -> Result<()> {
        let su = StoredUser::from(user);
        self.put_json(USERS_TABLE, &user.id, &su)
    }

    pub fn list_users(&self) -> Result<Vec<User>> {
        let mut users: Vec<User> = self
            .list_all::<StoredUser>(USERS_TABLE)?
            .into_iter()
            .map(User::from)
            .collect();
        users.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        Ok(users)
    }

    pub fn count_active_researchers(&self) -> Result<usize> {
        Ok(self
            .list_users()?
            .into_iter()
            .filter(|u| u.is_active && u.role == UserRole::Researcher)
            .count())
    }

    // ---------------- Patient Profile ----------------
    pub fn get_or_create_profile(&self, user: &User) -> Result<PatientProfile> {
        let stored = match self.get_json::<StoredProfile>(PROFILES_TABLE, &user.id)? {
            Some(p) => p,
            None => {
                let now = Utc::now();
                let p = StoredProfile {
                    id: Uuid::new_v4().to_string(),
                    user_id: user.id.clone(),
                    nik_anonymized: None,
                    birth_date: None,
                    age: None,
                    gender: None,
                    blood_type: None,
                    medical_history_summary: None,
                    clinical_locked_at: None,
                    photo_data_url: None,
                    is_verified: false,
                    created_at: now,
                    updated_at: now,
                };
                self.put_json(PROFILES_TABLE, &user.id, &p)?;
                p
            }
        };
        Ok(Self::hydrate_profile(&stored, user))
    }

    pub fn get_stored_profile(&self, user_id: &str) -> Result<Option<StoredProfile>> {
        self.get_json(PROFILES_TABLE, user_id)
    }

    pub fn save_stored_profile(&self, p: &StoredProfile) -> Result<()> {
        self.put_json(PROFILES_TABLE, &p.user_id, p)
    }

    pub fn hydrate_profile(stored: &StoredProfile, user: &User) -> PatientProfile {
        let age_detail = stored.birth_date.and_then(|bd| age_on(bd, today_wib()));
        let age = age_detail.as_ref().map(|d| d.years).or(stored.age);
        PatientProfile {
            id: stored.id.clone(),
            user_id: stored.user_id.clone(),
            email: user.email.clone(),
            full_name: user.full_name.clone(),
            nik_anonymized: stored.nik_anonymized.clone(),
            birth_date: stored.birth_date,
            age,
            age_detail,
            gender: stored.gender.clone(),
            blood_type: stored.blood_type.clone(),
            medical_history_summary: stored.medical_history_summary.clone(),
            is_verified: stored.is_verified,
            photo_data_url: stored.photo_data_url.clone(),
            locks: ProfileLocks {
                email: true,
                birth_date: stored.birth_date.is_some(),
                blood_type: stored.blood_type.is_some(),
                clinical: stored.clinical_locked_at.is_some(),
                full_name: false,
                photo: false,
            },
            clinical_locked_at: stored.clinical_locked_at,
            created_at: stored.created_at,
            updated_at: stored.updated_at,
        }
    }

    // ---------------- Chat Sessions & Messages ----------------
    pub fn upsert_session(&self, s: &ChatSession) -> Result<()> {
        self.put_json(SESSIONS_TABLE, &s.id, s)
    }

    pub fn get_session(&self, id: &str) -> Result<Option<ChatSession>> {
        self.get_json(SESSIONS_TABLE, id)
    }

    pub fn list_user_sessions(&self, user_id: &str) -> Result<Vec<ChatSession>> {
        let mut items: Vec<ChatSession> = self
            .list_all::<ChatSession>(SESSIONS_TABLE)?
            .into_iter()
            .filter(|s| s.user_id == user_id && !s.is_deleted)
            .collect();
        items.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        Ok(items)
    }

    pub fn count_all_sessions(&self) -> Result<usize> {
        Ok(self
            .list_all::<ChatSession>(SESSIONS_TABLE)?
            .into_iter()
            .filter(|s| !s.is_deleted)
            .count())
    }

    pub fn add_message(&self, msg: &ChatMessage) -> Result<()> {
        self.put_json(MESSAGES_TABLE, &msg.id, msg)
    }

    pub fn get_message(&self, msg_id: &str) -> Result<Option<ChatMessage>> {
        self.get_json(MESSAGES_TABLE, msg_id)
    }

    pub fn list_session_messages(&self, session_id: &str) -> Result<Vec<ChatMessage>> {
        let mut msgs: Vec<ChatMessage> = self
            .list_all::<ChatMessage>(MESSAGES_TABLE)?
            .into_iter()
            .filter(|m| m.session_id == session_id)
            .collect();
        msgs.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        Ok(msgs)
    }

    pub fn erase_user_clinical_history(&self, user_id: &str) -> Result<(usize, usize)> {
        let sessions: Vec<ChatSession> = self
            .list_all::<ChatSession>(SESSIONS_TABLE)?
            .into_iter()
            .filter(|s| s.user_id == user_id)
            .collect();
        let session_ids: std::collections::HashSet<String> =
            sessions.iter().map(|s| s.id.clone()).collect();
        let msgs: Vec<ChatMessage> = self
            .list_all::<ChatMessage>(MESSAGES_TABLE)?
            .into_iter()
            .filter(|m| session_ids.contains(&m.session_id))
            .collect();
        let mems: Vec<PatientMemoryItem> = self
            .list_all::<PatientMemoryItem>(MEMORIES_TABLE)?
            .into_iter()
            .filter(|m| m.user_id == user_id)
            .collect();

        let txn = self.db.begin_write()?;
        {
            let mut st = txn.open_table(SESSIONS_TABLE)?;
            for s in &sessions {
                st.remove(s.id.as_str())?;
            }
            let mut mt = txn.open_table(MESSAGES_TABLE)?;
            for m in &msgs {
                mt.remove(m.id.as_str())?;
            }
            let mut memt = txn.open_table(MEMORIES_TABLE)?;
            for mem in &mems {
                memt.remove(mem.id.as_str())?;
            }
        }
        txn.commit()?;
        Ok((sessions.len(), mems.len()))
    }

    // ---------------- Patient Memories ----------------
    pub fn list_user_memories(&self, user_id: &str, active_only: bool) -> Result<Vec<PatientMemoryItem>> {
        let mut items: Vec<PatientMemoryItem> = self
            .list_all::<PatientMemoryItem>(MEMORIES_TABLE)?
            .into_iter()
            .filter(|m| m.user_id == user_id && (!active_only || m.is_active))
            .collect();
        items.sort_by(|a, b| {
            b.is_pinned
                .cmp(&a.is_pinned)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });
        Ok(items)
    }

    pub fn upsert_memory(
        &self,
        user_id: &str,
        category: &str,
        memory_key: &str,
        content: &str,
        source_session_id: Option<String>,
        is_pinned: Option<bool>,
    ) -> Result<PatientMemoryItem> {
        let existing = self
            .list_user_memories(user_id, false)?
            .into_iter()
            .find(|m| m.memory_key == memory_key);
        let now = Utc::now();
        let item = match existing {
            Some(mut ex) => {
                ex.content = content.to_string();
                ex.category = category.to_string();
                ex.hit_count += 1;
                ex.updated_at = now;
                if let Some(p) = is_pinned {
                    ex.is_pinned = p;
                }
                if source_session_id.is_some() {
                    ex.source_session_id = source_session_id;
                }
                ex
            }
            None => PatientMemoryItem {
                id: Uuid::new_v4().to_string(),
                user_id: user_id.to_string(),
                category: category.to_string(),
                memory_key: memory_key.to_string(),
                content: content.to_string(),
                source_session_id,
                is_pinned: is_pinned.unwrap_or(false),
                is_active: true,
                hit_count: 1,
                created_at: now,
                updated_at: now,
            },
        };
        self.put_json(MEMORIES_TABLE, &item.id, &item)?;
        Ok(item)
    }

    pub fn get_memory(&self, id: &str) -> Result<Option<PatientMemoryItem>> {
        self.get_json(MEMORIES_TABLE, id)
    }

    pub fn save_memory(&self, item: &PatientMemoryItem) -> Result<()> {
        self.put_json(MEMORIES_TABLE, &item.id, item)
    }

    pub fn delete_memory(&self, user_id: &str, memory_id: &str) -> Result<bool> {
        if let Some(m) = self.get_memory(memory_id)? {
            if m.user_id != user_id {
                return Ok(false);
            }
            let txn = self.db.begin_write()?;
            {
                let mut t = txn.open_table(MEMORIES_TABLE)?;
                t.remove(memory_id)?;
            }
            txn.commit()?;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn clear_user_memories(&self, user_id: &str) -> Result<usize> {
        let items = self.list_user_memories(user_id, false)?;
        let count = items.len();
        let txn = self.db.begin_write()?;
        {
            let mut t = txn.open_table(MEMORIES_TABLE)?;
            for item in &items {
                t.remove(item.id.as_str())?;
            }
        }
        txn.commit()?;
        Ok(count)
    }

    // ---------------- Feedback ----------------
    pub fn save_feedback(&self, fb: &FeedbackRecord) -> Result<()> {
        self.put_json(FEEDBACK_TABLE, &fb.id, fb)
    }

    pub fn list_feedback(&self) -> Result<Vec<FeedbackRecord>> {
        let mut items: Vec<FeedbackRecord> = self.list_all(FEEDBACK_TABLE)?;
        items.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        Ok(items)
    }

    // ---------------- Datasets ----------------
    pub fn upsert_dataset(&self, d: &DatasetRecord) -> Result<()> {
        self.put_json(DATASETS_TABLE, &d.id, d)
    }

    pub fn get_dataset(&self, id: &str) -> Result<Option<DatasetRecord>> {
        self.get_json(DATASETS_TABLE, id)
    }

    pub fn list_datasets(&self) -> Result<Vec<DatasetRecord>> {
        let mut items: Vec<DatasetRecord> = self.list_all(DATASETS_TABLE)?;
        items.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        Ok(items)
    }

    // ---------------- Knowledge Graph Overrides ----------------
    pub fn upsert_graph_node(&self, n: &GraphNode) -> Result<()> {
        self.put_json(GRAPH_NODES_TABLE, &n.id, n)
    }

    pub fn list_graph_nodes(&self) -> Result<Vec<GraphNode>> {
        self.list_all(GRAPH_NODES_TABLE)
    }

    pub fn upsert_graph_edge(&self, e: &GraphEdge) -> Result<()> {
        self.put_json(GRAPH_EDGES_TABLE, &e.id.to_string(), e)
    }

    pub fn list_graph_edges(&self) -> Result<Vec<GraphEdge>> {
        self.list_all(GRAPH_EDGES_TABLE)
    }

    // ---------------- Audit Logs ----------------
    pub fn record_audit(
        &self,
        user_id: Option<String>,
        action: &str,
        resource_type: &str,
        resource_id: Option<String>,
        status: &str,
        ip_address: Option<String>,
        details: Option<String>,
    ) -> Result<()> {
        let entry = AuditLogEntry {
            id: Uuid::new_v4().to_string(),
            user_id,
            action: action.to_string(),
            resource_type: resource_type.to_string(),
            resource_id,
            status: status.to_string(),
            ip_address,
            details,
            created_at: Utc::now(),
        };
        self.put_json(AUDIT_LOGS_TABLE, &entry.id, &entry)
    }

    pub fn list_audit_logs(&self, limit: usize, action_filter: Option<&str>) -> Result<Vec<AuditLogEntry>> {
        let mut items: Vec<AuditLogEntry> = self
            .list_all::<AuditLogEntry>(AUDIT_LOGS_TABLE)?
            .into_iter()
            .filter(|a| action_filter.map(|f| a.action == f).unwrap_or(true))
            .collect();
        items.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        items.truncate(limit);
        Ok(items)
    }

    // ---------------- Password Reset Codes ----------------
    pub fn save_reset_code(&self, entry: &ResetCodeEntry) -> Result<()> {
        self.put_json(RESET_CODES_TABLE, &entry.user_id, entry)
    }

    pub fn get_reset_code(&self, user_id: &str) -> Result<Option<ResetCodeEntry>> {
        self.get_json(RESET_CODES_TABLE, user_id)
    }

    pub fn delete_reset_code(&self, user_id: &str) -> Result<()> {
        let txn = self.db.begin_write()?;
        {
            let mut t = txn.open_table(RESET_CODES_TABLE)?;
            t.remove(user_id)?;
        }
        txn.commit()?;
        Ok(())
    }
}
