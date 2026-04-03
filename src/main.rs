use std::sync::{Arc, RwLock};

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};

use crossref_server_core::{
    apply_update, health_response, perform_search, IndexState, SearchRequest, SearchResponse,
    UpdateRequest, UpdateResponse,
};

#[derive(Clone)]
struct AppState {
    inner: Arc<RwLock<IndexState>>,
}

#[tokio::main]
async fn main() {
    let app_state = AppState {
        inner: Arc::new(RwLock::new(IndexState::default())),
    };

    let app = Router::new()
        .route("/health", get(health_handler))
        .route("/update", post(update_handler))
        .route("/search", post(search_handler))
        .with_state(app_state);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:39172")
        .await
        .expect("bind 127.0.0.1:39172 failed");
    axum::serve(listener, app).await.expect("server failed");
}

async fn health_handler() -> Json<crossref_server_core::HealthResponse> {
    Json(health_response())
}

async fn update_handler(
    State(state): State<AppState>,
    Json(req): Json<UpdateRequest>,
) -> Result<Json<UpdateResponse>, (StatusCode, String)> {
    let mut guard = state
        .inner
        .write()
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "lock poisoned".to_string()))?;
    Ok(Json(apply_update(&mut guard, req)))
}

async fn search_handler(
    State(state): State<AppState>,
    Json(req): Json<SearchRequest>,
) -> Result<Json<SearchResponse>, (StatusCode, String)> {
    let guard = state
        .inner
        .read()
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "lock poisoned".to_string()))?;
    Ok(Json(perform_search(&guard, &req)))
}
