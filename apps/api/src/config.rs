use std::env;

#[derive(Clone)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub database_url: String,
    pub jwt_secret: String,
    pub access_token_ttl_seconds: i64,
    pub refresh_token_ttl_days: i64,
    pub openai_api_key: Option<String>,
    pub anthropic_api_key: Option<String>,
    pub gemini_api_key: Option<String>,
    pub deepseek_api_key: Option<String>,
    pub xai_api_key: Option<String>,
    pub coinpayments: Option<crate::payments::CoinPaymentsConfig>,
}

impl Config {
    pub fn from_env() -> Result<Self, Box<dyn std::error::Error>> {
        let jwt_secret = env::var("JWT_SECRET")?;
        if jwt_secret.len() < 32 {
            return Err("JWT_SECRET must contain at least 32 bytes".into());
        }
        let access_token_ttl_seconds = env::var("ACCESS_TOKEN_TTL_SECONDS")
            .unwrap_or_else(|_| "900".into()).parse::<i64>()?;
        let refresh_token_ttl_days = env::var("REFRESH_TOKEN_TTL_DAYS")
            .unwrap_or_else(|_| "30".into()).parse::<i64>()?;
        if access_token_ttl_seconds <= 0 || refresh_token_ttl_days <= 0 {
            return Err("token lifetimes must be positive".into());
        }
        Ok(Self {
            host: env::var("APP_HOST").unwrap_or_else(|_| "127.0.0.1".into()),
            port: env::var("APP_PORT").unwrap_or_else(|_| "8080".into()).parse()?,
            database_url: env::var("DATABASE_URL")?,
            jwt_secret,
            access_token_ttl_seconds,
            refresh_token_ttl_days,
            openai_api_key: env::var("OPENAI_API_KEY").ok().filter(|v| !v.trim().is_empty()),
            anthropic_api_key: env::var("ANTHROPIC_API_KEY").ok().filter(|v| !v.trim().is_empty()),
            gemini_api_key: env::var("GEMINI_API_KEY").ok().filter(|v| !v.trim().is_empty()),
            deepseek_api_key: env::var("DEEPSEEK_API_KEY").ok().filter(|v| !v.trim().is_empty()),
            xai_api_key: env::var("XAI_API_KEY").ok().filter(|v| !v.trim().is_empty()),
            coinpayments: crate::payments::CoinPaymentsConfig::from_env(),
        })
    }
}
