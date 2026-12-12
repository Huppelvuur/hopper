use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;

use crate::gcp::GceClient;
use crate::hopper::{Dying, HopError, Hopper};

pub type AppState = Arc<Hopper<GceClient>>;

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/v1/hop", post(hop))
        .route("/v1/reconcile", post(reconcile))
        .with_state(state)
}

#[derive(Debug, Deserialize)]
struct HopRequest {
    instance_id: String,
    #[serde(default)]
    instance_name: Option<String>,
    #[serde(default)]
    zone: Option<String>,
    #[serde(default)]
    reason: Option<String>,
}

async fn hop(State(state): State<AppState>, Json(req): Json<HopRequest>) -> Response {
    let reason = req.reason.unwrap_or_else(|| "hop".into());
    tracing::info!(instance = ?req.instance_name, id = %req.instance_id, zone = ?req.zone, %reason, "hop requested");
    let dying = Dying {
        id: req.instance_id,
        zone: req.zone.map(|z| z.rsplit('/').next().unwrap_or_default().to_string()),
    };
    run(state, Some(dying), reason).await
}

async fn reconcile(State(state): State<AppState>) -> Response {
    tracing::info!("reconcile requested");
    run(state, None, "reconcile".into()).await
}

/// Runs in its own task so a dying VM dropping its connection mid-hop cannot cancel the hop.
async fn run(state: AppState, dying: Option<Dying>, reason: String) -> Response {
    let result = tokio::spawn(async move { state.ensure(dying, &reason).await }).await;
    match result {
        Ok(Ok(outcome)) => Json(outcome).into_response(),
        Ok(Err(HopError::Exhausted { tried })) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "result": "exhausted", "tried_zones": tried })),
        )
            .into_response(),
        Ok(Err(HopError::Fatal(msg))) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "result": "fatal", "error": msg })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "result": "panic", "error": e.to_string() })),
        )
            .into_response(),
    }
}
