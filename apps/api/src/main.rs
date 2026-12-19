mod admin;
mod apikeys;
mod auth;
mod catalog;
mod config;
mod gateway;
mod payments;
pub mod error;
mod providers;
mod routes;
mod state;
pub mod wallet;

use std::net::SocketAddr;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .json()
        .init();

    let config = config::Config::from_env()?;
    let state = state::AppState::connect(&config).await?;
    tokio::spawn(payments::reconcile_loop(state.clone()));
    let app = routes::router(state);
    let address = SocketAddr::new(config.host.parse()?, config.port);
    let listener = tokio::net::TcpListener::bind(address).await?;
    tracing::info!(%address, "laopy API listening");
    axum::serve(listener, app).await?;
    Ok(())
}
