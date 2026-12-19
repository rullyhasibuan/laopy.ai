use crate::config::Config;
use sqlx::{PgPool, postgres::PgPoolOptions};

#[derive(Clone)]
pub struct ProviderKeys {
    pub openai: Option<String>,
    pub anthropic: Option<String>,
    pub google: Option<String>,
    pub deepseek: Option<String>,
    pub xai: Option<String>,
}

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub jwt_secret: String,
    pub access_token_ttl_seconds: i64,
    pub refresh_token_ttl_days: i64,
    pub http: reqwest::Client,
    pub provider_keys: ProviderKeys,
    pub coinpayments: Option<crate::payments::CoinPaymentsConfig>,
}

impl AppState {
    pub async fn connect(config: &Config) -> Result<Self, Box<dyn std::error::Error>> {
        let db = PgPoolOptions::new()
            .max_connections(20)
            .connect(&config.database_url)
            .await?;
        sqlx::migrate!("./migrations").run(&db).await?;
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(90))
            .build()?;
        Ok(Self {
            db,
            jwt_secret: config.jwt_secret.clone(),
            access_token_ttl_seconds: config.access_token_ttl_seconds,
            refresh_token_ttl_days: config.refresh_token_ttl_days,
            http,
            provider_keys: ProviderKeys {
                openai: config.openai_api_key.clone(),
                anthropic: config.anthropic_api_key.clone(),
                google: config.gemini_api_key.clone(),
                deepseek: config.deepseek_api_key.clone(),
                xai: config.xai_api_key.clone(),
            },
            coinpayments: config.coinpayments.clone(),
        })
    }
}
