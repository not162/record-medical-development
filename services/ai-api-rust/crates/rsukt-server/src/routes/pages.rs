use askama::Template;
use axum::{
    extract::Path,
    http::{header, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
    Json,
};
use rsukt_core::UserRole;
use serde_json::json;

use crate::security::OptionalAuthUser;

#[derive(Template)]
#[template(path = "index.html")]
struct IndexTemplate {
    is_authenticated: bool,
    is_admin: bool,
}

#[derive(Template)]
#[template(path = "auth.html")]
struct AuthTemplate {
    page_title: &'static str,
    mode: &'static str,
}

#[derive(Template)]
#[template(path = "chat.html")]
struct ChatTemplate {
    is_authenticated: bool,
    is_admin: bool,
    username: String,
}

#[derive(Template)]
#[template(path = "patient_portal.html")]
struct PatientPortalTemplate {
    page_title: &'static str,
    view: &'static str,
    username: String,
    role_label: &'static str,
}

#[derive(Template)]
#[template(path = "admin.html")]
struct AdminTemplate {
    is_admin: bool,
    is_researcher: bool,
    restricted: bool,
    username: String,
    role_label: &'static str,
    section: String,
    section_title: String,
}

fn render_html<T: Template>(tpl: T) -> Response {
    match tpl.render() {
        Ok(html) => Html(html).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Template render error: {}", e),
        )
            .into_response(),
    }
}

pub async fn index(OptionalAuthUser(user): OptionalAuthUser) -> Response {
    let is_authenticated = user.is_some();
    let is_admin = user.as_ref().map(|u| u.role.is_admin()).unwrap_or(false);
    render_html(IndexTemplate {
        is_authenticated,
        is_admin,
    })
}

pub async fn login_page() -> Response {
    render_html(AuthTemplate {
        page_title: "Masuk",
        mode: "login",
    })
}

pub async fn register_page() -> Response {
    render_html(AuthTemplate {
        page_title: "Daftar Akun Pasien",
        mode: "register",
    })
}

pub async fn forgot_password_page() -> Response {
    render_html(AuthTemplate {
        page_title: "Lupa Kata Sandi",
        mode: "forgot",
    })
}

pub async fn chat_page(OptionalAuthUser(user): OptionalAuthUser) -> Response {
    let is_authenticated = user.is_some();
    let is_admin = user.as_ref().map(|u| u.role.is_admin()).unwrap_or(false);
    let username = user
        .as_ref()
        .map(|u| u.username.clone())
        .unwrap_or_else(|| "Tamu".to_string());
    render_html(ChatTemplate {
        is_authenticated,
        is_admin,
        username,
    })
}

fn render_portal(
    user: Option<rsukt_core::User>,
    page_title: &'static str,
    view: &'static str,
) -> Response {
    let username = user
        .as_ref()
        .map(|u| u.username.clone())
        .unwrap_or_else(|| "Tamu".to_string());
    let role_label = user
        .as_ref()
        .map(|u| u.role.label_id())
        .unwrap_or("Tidak dikenal");
    render_html(PatientPortalTemplate {
        page_title,
        view,
        username,
        role_label,
    })
}

pub async fn chat_history_page(OptionalAuthUser(user): OptionalAuthUser) -> Response {
    render_portal(user, "Riwayat Percakapan", "history")
}

pub async fn chat_tips_page(OptionalAuthUser(user): OptionalAuthUser) -> Response {
    render_portal(user, "Tips Hidup Sehat", "tips")
}

pub async fn profile_page(OptionalAuthUser(user): OptionalAuthUser) -> Response {
    render_portal(user, "Profil Saya", "profile")
}

pub async fn settings_page(OptionalAuthUser(user): OptionalAuthUser) -> Response {
    render_portal(user, "Pengaturan Akun & Privasi", "settings")
}

pub async fn privacy_page(OptionalAuthUser(user): OptionalAuthUser) -> Response {
    render_portal(user, "Kebijakan Privasi", "privacy")
}

pub async fn terms_page(OptionalAuthUser(user): OptionalAuthUser) -> Response {
    render_portal(user, "Syarat & Ketentuan", "terms")
}

pub async fn admin_root_redirect() -> Redirect {
    Redirect::temporary("/admin/dashboard")
}

pub async fn admin_section(
    OptionalAuthUser(user): OptionalAuthUser,
    Path(section): Path<String>,
) -> Response {
    render_admin(user, section)
}

pub async fn admin_datasets_imports(OptionalAuthUser(user): OptionalAuthUser) -> Response {
    render_admin(user, "datasets".to_string())
}

fn render_admin(user: Option<rsukt_core::User>, section: String) -> Response {
    let is_admin = user.as_ref().map(|u| u.role.is_admin()).unwrap_or(false);
    let is_researcher = user
        .as_ref()
        .map(|u| u.role == UserRole::Researcher)
        .unwrap_or(false);
    let username = user
        .as_ref()
        .map(|u| u.username.clone())
        .unwrap_or_else(|| "Tamu".to_string());
    let role_label = user
        .as_ref()
        .map(|u| u.role.label_id())
        .unwrap_or("Tidak dikenal");

    let operational = ["dashboard", "feedback", "audit-logs", "settings"];
    let restricted = is_admin && !is_researcher && !operational.contains(&section.as_str());

    let section_title = match section.as_str() {
        "dashboard" => "Ringkasan Operasional RSUKT",
        "feedback" => "Masukan Pengguna (RLHF)",
        "audit-logs" => "Catatan Aktivitas & Audit Keamanan",
        "settings" => "Pengaturan Sistem",
        "users" => "Kelola Pengguna & Peran",
        "datasets" => "Kelola Data Latih",
        "knowledge-base" => "Basis Pengetahuan Klinis",
        "graph" => "Peta Hubungan Penyakit (Knowledge Graph)",
        "insights" => "Insight Pasien & RLHF",
        "training" => "Latih Model AI",
        "models" => "Daftar Model AI",
        "evaluation" => "Uji Kualitas Model",
        "annotations" => "Pemberian Label Data",
        _ => "Ruang Kerja Admin RSUKT",
    }
    .to_string();

    render_html(AdminTemplate {
        is_admin,
        is_researcher,
        restricted,
        username,
        role_label,
        section,
        section_title,
    })
}

pub async fn manifest_json() -> impl IntoResponse {
    Json(json!({
        "name": "Clinic with Agent Healthy (RSUKT Rust)",
        "short_name": "Agent Healthy",
        "start_url": "/",
        "display": "standalone",
        "background_color": "#f4f7fc",
        "theme_color": "#2563eb"
    }))
}

pub async fn robots_txt() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        "User-agent: *\nAllow: /\nDisallow: /admin/\nDisallow: /api/\n",
    )
}

pub async fn sitemap_xml() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/xml; charset=utf-8")],
        r#"<?xml version="1.0" encoding="UTF-8"?>
<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">
  <url><loc>/</loc></url>
  <url><loc>/chat</loc></url>
  <url><loc>/login</loc></url>
  <url><loc>/register</loc></url>
  <url><loc>/privacy</loc></url>
  <url><loc>/terms</loc></url>
</urlset>"#,
    )
}
