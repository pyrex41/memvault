use crate::model::{NoteTier, SearchEngine, SearchQuery};
use crate::vault::VaultEngine;
use anyhow::Result;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(Deserialize)]
struct SearchParams {
    q: String,
    tier: Option<String>,
    project: Option<String>,
    include_superseded: Option<bool>,
    engine: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
struct ViewParams {
    project: Option<String>,
}

#[derive(Deserialize)]
struct RecordLessonReq {
    id: String,
    title: String,
    project: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    sources: Vec<String>,
    #[serde(default)]
    supersedes: Vec<String>,
    #[serde(default)]
    contradicts: Vec<String>,
    body: String,
}

#[derive(Deserialize)]
struct ArchiveSessionReq {
    id: String,
    title: String,
    project: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    body: String,
}

pub async fn serve(engine: VaultEngine, bind: &str) -> Result<()> {
    let state = Arc::new(engine);
    let app = Router::new()
        .route("/health", get(|| async { Json(json!({ "ok": true })) }))
        .route("/rebuild", post(handle_rebuild))
        .route("/search", get(handle_search))
        .route("/notes/:id", get(handle_get_note))
        .route("/views/:kind", get(handle_view))
        .route("/lessons", post(handle_record_lesson))
        .route("/sessions", post(handle_archive_session))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(bind).await?;
    eprintln!("memvault HTTP listening on http://{bind}");
    axum::serve(listener, app).await?;
    Ok(())
}

async fn handle_rebuild(State(engine): State<Arc<VaultEngine>>) -> Result<Json<Value>, StatusCode> {
    let stats = engine.rebuild().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(json!(stats)))
}

async fn handle_search(
    State(engine): State<Arc<VaultEngine>>,
    Query(p): Query<SearchParams>,
) -> Result<Json<Value>, StatusCode> {
    let search_engine = match p.engine.as_deref().unwrap_or("hybrid") {
        "tantivy" => SearchEngine::Tantivy,
        "fts5" => SearchEngine::Fts5,
        _ => SearchEngine::Hybrid,
    };
    let hits = engine
        .search(&SearchQuery {
            query: p.q,
            tier: p.tier.as_deref().map(NoteTier::from_str),
            project: p.project,
            include_superseded: p.include_superseded.unwrap_or(false),
            engine: search_engine,
            limit: p.limit.unwrap_or(10),
        })
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(json!({ "hits": hits })))
}

async fn handle_get_note(
    State(engine): State<Arc<VaultEngine>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    match engine.get_note(&id).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)? {
        Some(note) => Ok(Json(note)),
        None => Err(StatusCode::NOT_FOUND),
    }
}

async fn handle_view(
    State(engine): State<Arc<VaultEngine>>,
    Path(kind): Path<String>,
    Query(p): Query<ViewParams>,
) -> Result<Json<Value>, StatusCode> {
    let rows = engine
        .list_view(&kind, p.project.as_deref())
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    Ok(Json(json!({ "view": kind, "rows": rows })))
}

async fn handle_record_lesson(
    State(engine): State<Arc<VaultEngine>>,
    Json(req): Json<RecordLessonReq>,
) -> Result<Json<Value>, StatusCode> {
    let path = engine
        .record_lesson(
            &req.id,
            &req.title,
            req.project.as_deref(),
            &req.tags,
            &req.sources,
            &req.supersedes,
            &req.contradicts,
            &req.body,
        )
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(json!({ "saved": path.display().to_string() })))
}

async fn handle_archive_session(
    State(engine): State<Arc<VaultEngine>>,
    Json(req): Json<ArchiveSessionReq>,
) -> Result<Json<Value>, StatusCode> {
    let path = engine
        .archive_session(
            &req.id,
            &req.title,
            req.project.as_deref(),
            &req.tags,
            &req.body,
        )
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(json!({ "saved": path.display().to_string() })))
}
