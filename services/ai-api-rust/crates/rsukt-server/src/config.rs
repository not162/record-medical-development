use std::path::PathBuf;

pub const DEFAULT_JWT_SECRET: &str =
    "dev-only-clinical-ai-jwt-secret-change-in-production-2026";

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub host: String,
    pub port: u16,
    pub environment: String,
    pub is_production: bool,
    pub jwt_secret: String,
    pub jwt_expire_minutes: i64,
    pub admin_bootstrap_password: Option<String>,
    pub chat_enabled: bool,
    pub db_path: PathBuf,
}

impl AppConfig {
    pub fn from_env() -> Self {
        let environment = std::env::var("ENVIRONMENT")
            .unwrap_or_else(|_| "development".to_string())
            .trim()
            .to_lowercase();
        let is_production = environment == "production" || std::env::var("VERCEL").is_ok();

        let host = std::env::var("HOST").unwrap_or_else(|_| "0.0.0.0".to_string());
        let port = std::env::var("PORT")
            .ok()
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(8080);

        let jwt_secret = std::env::var("JWT_SECRET_KEY")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if is_production {
                    panic!("JWT_SECRET_KEY must be set in production");
                }
                DEFAULT_JWT_SECRET.to_string()
            });

        let jwt_expire_minutes = std::env::var("JWT_ACCESS_TOKEN_EXPIRE_MINUTES")
            .ok()
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(720);

        let admin_bootstrap_password = std::env::var("ADMIN_BOOTSTRAP_PASSWORD")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let chat_enabled = !matches!(
            std::env::var("CHAT_ENABLED")
                .unwrap_or_else(|_| "true".to_string())
                .trim()
                .to_lowercase()
                .as_str(),
            "false" | "0" | "disabled" | "no"
        );

        let db_path = std::env::var("DATABASE_FILE")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("data/clinical_agent.redb"));

        Self {
            host,
            port,
            environment,
            is_production,
            jwt_secret,
            jwt_expire_minutes,
            admin_bootstrap_password,
            chat_enabled,
            db_path,
        }
    }
}
