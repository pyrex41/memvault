use crate::feedback::FeedbackEntry;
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
    #[serde(default)]
    q: String,
    tier: Option<String>,
    project: Option<String>,
    include_superseded: Option<bool>,
    engine: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
struct GetNoteParams {
    target: Option<String>,
    max_tokens: Option<u32>,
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
    paths: Vec<String>,
    #[serde(default)]
    symbols: Vec<String>,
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
    summary: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    body: String,
}

#[derive(Deserialize)]
struct InvariantsCheckReq {
    path: Option<String>,
    #[serde(default)]
    symbols: Vec<String>,
    scope: Option<String>,
    max_tokens: Option<u32>,
}

#[derive(Deserialize)]
struct FeedbackReq {
    message: String,
    kind: Option<String>,
    project: Option<String>,
    agent: Option<String>,
    context: Option<String>,
}

#[derive(Deserialize)]
struct FeedbackParams {
    limit: Option<usize>,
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
        .route("/invariants/check", post(handle_check_invariants))
        .route("/feedback", post(handle_post_feedback).get(handle_get_feedback))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(bind).await?;
    eprintln!("memvault HTTP listening on http://{bind}");
    axum::serve(listener, app).await?;
    Ok(())
}

async fn handle_rebuild(State(engine): State<Arc<VaultEngine>>) -> Result<Json<Value>, StatusCode> {
    let stats = engine
        .rebuild()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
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
    Query(p): Query<GetNoteParams>,
) -> Result<Json<Value>, StatusCode> {
    match engine
        .get_note(&id, p.target.as_deref(), p.max_tokens)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    {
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
    let out = engine
        .record_lesson(
            &req.id,
            &req.title,
            req.project.as_deref(),
            &req.tags,
            &req.paths,
            &req.symbols,
            &req.sources,
            &req.supersedes,
            &req.contradicts,
            &req.body,
        )
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(json!({
        "id": out.id,
        "saved": out.path.display().to_string(),
        "possible_supersedes": out.possible_supersedes,
        "possible_conflicts": out.possible_conflicts,
    })))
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
            req.summary.as_deref(),
            &req.body,
        )
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(json!({ "saved": path.display().to_string() })))
}

async fn handle_check_invariants(
    State(engine): State<Arc<VaultEngine>>,
    Json(req): Json<InvariantsCheckReq>,
) -> Result<Json<Value>, StatusCode> {
    let res = engine
        .check_invariants(
            req.path.as_deref(),
            &req.symbols,
            req.scope.as_deref(),
            req.max_tokens.unwrap_or(400),
        )
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(
        serde_json::to_value(res).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?,
    ))
}

async fn handle_post_feedback(
    State(engine): State<Arc<VaultEngine>>,
    Json(req): Json<FeedbackReq>,
) -> Result<Json<Value>, StatusCode> {
    if req.message.trim().is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let mut entry = FeedbackEntry::new(
        "http",
        req.kind.as_deref().unwrap_or("feedback"),
        req.message,
    );
    entry.project = req.project;
    entry.agent = req.agent;
    entry.context = req.context;
    let path = engine
        .leave_feedback(&entry)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(
        json!({ "saved": path.display().to_string(), "entry": entry }),
    ))
}

async fn handle_get_feedback(
    State(engine): State<Arc<VaultEngine>>,
    Query(p): Query<FeedbackParams>,
) -> Result<Json<Value>, StatusCode> {
    let entries = engine
        .read_feedback(p.limit)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(json!({ "entries": entries })))
}
