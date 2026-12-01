use std::path::PathBuf;
use std::sync::Arc;

use axum::{Json, Router, routing::get};
use serde_json::{Value, json};

use crate::clock::Clock;
use crate::config::ServeConfig;

pub mod cities;
pub mod clock;
pub mod config;
pub mod db;
pub mod error;
pub mod stats;

// Webhook receiving (RIN-3) uncomments the next line.
// pub mod webhooks;

// Event processing (RIN-4) uncomments the next line.
// pub mod drain;

/// Shared request state, built once from [`ServeConfig`]. Holds no cache.
/// Deliberately has no `Debug`: it holds secrets.
#[derive(Clone)]
pub struct AppState {
    pub db_path: Arc<PathBuf>,
    pub admin_token: Arc<str>,
    pub webhook_secret: Arc<[u8]>,
    pub clock: Clock,
}

impl From<ServeConfig> for AppState {
    fn from(config: ServeConfig) -> Self {
        AppState {
            db_path: Arc::new(config.db_path),
            admin_token: Arc::from(config.admin_token),
            webhook_secret: Arc::from(config.webhook_secret),
            clock: config.clock,
        }
    }
}

/// Builds the HTTP router for the `serve` command.
pub fn app(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/stats/daily", get(stats::daily))
        // Webhook receiving (RIN-3) uncomments the next line.
        // .merge(webhooks::router())
        .with_state(state)
}

async fn health() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}
