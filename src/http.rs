use crate::feedback::FeedbackEntry;
use crate::model::{NoteTier, SearchEngine, SearchQuery};
use crate::vault::VaultEngine;
use anyhow::Result;
use axum::extract::{Path, Query, Request, State};
use axum::http::header::{HOST, ORIGIN};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::http::StatusCode;
use axum::body::Bytes;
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
    from_line: Option<usize>,
    max_lines: Option<usize>,
    line_numbers: Option<bool>,
}

#[derive(Deserialize)]
struct ViewParams {
    project: Option<String>,
}

#[derive(Deserialize)]
struct TimelineParams {
    scope: Option<String>,
    recent_leaves: Option<u32>,
    max_chars: Option<usize>,
}

#[derive(Deserialize)]
struct ZoomParams {
    scope: Option<String>,
    start_seq: u32,
    span: u32,
    offset: Option<usize>,
    limit: Option<usize>,
    filter_path: Option<String>,
}

#[derive(Deserialize)]
struct PendingParams {
    scope: Option<String>,
}

#[derive(Deserialize)]
struct PutNodeReq {
    scope: String,
    level: u32,
    start_seq: u32,
    summary: String,
}

#[derive(Deserialize)]
struct RecordLessonReq {
    id: String,
    title: String,
    project: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    aliases: Vec<String>,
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
    #[serde(default)]
    assumptions: Vec<String>,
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

#[derive(Deserialize)]
struct ZoomBudgetReq {
    scope: Option<String>,
    query: Option<String>,
    max_tokens: Option<u32>,
}

#[derive(Deserialize)]
struct RetractReq {
    assumption_id: String,
    reason: Option<String>,
}

#[derive(Deserialize)]
struct RecordAccessReq {
    item_ids: Vec<String>,
}

#[derive(Deserialize)]
struct SyncDiffReq {
    remote_root: String,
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
struct SliceSessionReq {
    target: String,
    max_tokens: Option<u32>,
    max_hops: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct HttpGuardConfig {
    pub bind_host: String,
    pub allowed_origins: Vec<String>,
    pub allowed_hosts: Vec<String>,
}

fn parse_env_list(var: &str) -> Vec<String> {
    std::env::var(var)
        .unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn extract_host_without_port(raw: &str) -> &str {
    let s = raw.trim();
    if let Some(rest) = s.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            return &rest[..end];
        }
    }
    match s.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') && port.bytes().all(|b| b.is_ascii_digit()) => {
            host
        }
        _ => s,
    }
}

fn extract_origin_host(origin: &str) -> Option<&str> {
    let rest = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))?;
    let authority = rest.split('/').next()?;
    Some(extract_host_without_port(authority))
}

fn is_loopback_host(host: &str) -> bool {
    let h = host.trim().to_ascii_lowercase();
    h == "localhost" || h == "127.0.0.1" || h == "::1"
}

impl HttpGuardConfig {
    pub fn from_bind_and_env(bind: &str) -> Self {
        Self {
            bind_host: extract_host_without_port(bind).to_string(),
            allowed_origins: parse_env_list("MEMVAULT_ALLOWED_ORIGINS"),
            allowed_hosts: parse_env_list("MEMVAULT_ALLOWED_HOSTS"),
        }
    }

    fn origin_allowed(&self, origin: &str) -> bool {
        if self.allowed_origins.iter().any(|o| o == "*") {
            return true;
        }
        let norm = origin.trim().trim_end_matches('/');
        if self
            .allowed_origins
            .iter()
            .any(|o| o.trim_end_matches('/').eq_ignore_ascii_case(norm))
        {
            return true;
        }
        extract_origin_host(norm).is_some_and(is_loopback_host)
    }

    fn host_allowed(&self, raw_host: &str) -> bool {
        if self.bind_host == "0.0.0.0" && self.allowed_hosts.is_empty() {
            return true;
        }
        let host = extract_host_without_port(raw_host);
        is_loopback_host(host)
            || host.eq_ignore_ascii_case(&self.bind_host)
            || self
                .allowed_hosts
                .iter()
                .any(|h| extract_host_without_port(h).eq_ignore_ascii_case(host))
    }
}

async fn origin_host_guard(
    State(guard): State<Arc<HttpGuardConfig>>,
    req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    if let Some(origin_val) = req.headers().get(ORIGIN) {
        let origin = origin_val.to_str().map_err(|_| StatusCode::FORBIDDEN)?;
        if !guard.origin_allowed(origin) {
            return Err(StatusCode::FORBIDDEN);
        }
    }
    if !(guard.bind_host == "0.0.0.0" && guard.allowed_hosts.is_empty()) {
        if let Some(host_val) = req.headers().get(HOST) {
            let host = host_val.to_str().map_err(|_| StatusCode::FORBIDDEN)?;
            if !guard.host_allowed(host) {
                return Err(StatusCode::FORBIDDEN);
            }
        }
    }
    Ok(next.run(req).await)
}

pub fn build_router(engine: Arc<VaultEngine>, guard: HttpGuardConfig) -> Router {
    let guard_state = Arc::new(guard);
    Router::new()
        .route("/health", get(|| async { Json(json!({ "ok": true })) }))
        .route("/rebuild", post(handle_rebuild))
        .route("/search", get(handle_search))
        .route("/notes/:id", get(handle_get_note))
        .route("/note/:id", get(handle_get_note))
        .route("/views/:kind", get(handle_view))
        .route("/lessons", post(handle_record_lesson))
        .route("/sessions", post(handle_archive_session))
        .route("/timeline", get(handle_timeline))
        .route("/zoom", get(handle_zoom))
        .route("/tree-nodes", post(handle_put_node))
        .route("/pending-compactions", get(handle_pending))
        .route("/feedback", post(handle_post_feedback).get(handle_get_feedback))
        .route("/zoom-budget", post(handle_zoom_budget))
        .route("/retract-assumption", post(handle_retract_assumption))
        .route("/explain/:id", get(handle_explain_fact))
        .route("/record-access", post(handle_record_access))
        .route("/sync/head", get(sync_head))
        .route("/sync/chunks/:hash", get(sync_get_chunk).put(sync_put_chunk))
        .route("/sync/diff", post(sync_diff))
        .route("/invariants/check", post(handle_check_invariants))
        .route("/sessions/:id/slice", post(handle_slice_session))
        .with_state(engine)
        .layer(middleware::from_fn_with_state(
            guard_state,
            origin_host_guard,
        ))
}

pub async fn serve(engine: VaultEngine, bind: &str) -> Result<()> {
    let guard = HttpGuardConfig::from_bind_and_env(bind);
    if guard.bind_host == "0.0.0.0" && guard.allowed_hosts.is_empty() {
        eprintln!(
            "WARNING: memvault HTTP bound to 0.0.0.0 with no MEMVAULT_ALLOWED_HOSTS; server is unauthenticated and Host checks are disabled."
        );
    }
    let app = build_router(Arc::new(engine), guard);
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
    Query(p): Query<GetNoteParams>,
) -> Result<Json<Value>, StatusCode> {
    match engine
        .get_note_opts(
            &id,
            p.target.as_deref(),
            p.max_tokens,
            p.from_line,
            p.max_lines,
            p.line_numbers,
        )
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
            &req.aliases,
            &req.paths,
            &req.symbols,
            &req.sources,
            &req.supersedes,
            &req.contradicts,
            &req.assumptions,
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

async fn handle_timeline(
    State(engine): State<Arc<VaultEngine>>,
    Query(p): Query<TimelineParams>,
) -> Result<Json<Value>, StatusCode> {
    let scope = p.scope.as_deref().unwrap_or("global");
    let entries = engine
        .timeline(scope, p.recent_leaves.unwrap_or(8), p.max_chars)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(json!({ "scope": scope, "entries": entries })))
}

async fn handle_zoom(
    State(engine): State<Arc<VaultEngine>>,
    Query(p): Query<ZoomParams>,
) -> Result<Json<Value>, StatusCode> {
    let scope = p.scope.as_deref().unwrap_or("global");
    let res = engine
        .zoom_filtered(
            scope,
            p.start_seq,
            p.span,
            p.offset.unwrap_or(0),
            p.limit.unwrap_or(16000),
            p.filter_path.as_deref(),
        )
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    Ok(Json(res))
}

async fn handle_put_node(
    State(engine): State<Arc<VaultEngine>>,
    Json(req): Json<PutNodeReq>,
) -> Result<Json<Value>, StatusCode> {
    let node = engine
        .put_tree_node(&req.scope, req.level, req.start_seq, &req.summary)
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    Ok(Json(json!({ "node": node })))
}

async fn handle_pending(
    State(engine): State<Arc<VaultEngine>>,
    Query(p): Query<PendingParams>,
) -> Result<Json<Value>, StatusCode> {
    let pending = engine
        .pending_compactions(p.scope.as_deref())
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(json!({ "pending": pending })))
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
    Ok(Json(json!({ "saved": path.display().to_string(), "entry": entry })))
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

async fn handle_zoom_budget(
    State(engine): State<Arc<VaultEngine>>,
    Json(req): Json<ZoomBudgetReq>,
) -> Result<Json<Value>, StatusCode> {
    let res = engine
        .zoom_to_budget(
            req.scope.as_deref().unwrap_or("global"),
            req.query.as_deref().unwrap_or(""),
            req.max_tokens.unwrap_or(2000),
        )
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    Ok(Json(res))
}

async fn handle_retract_assumption(
    State(engine): State<Arc<VaultEngine>>,
    Json(req): Json<RetractReq>,
) -> Result<Json<Value>, StatusCode> {
    let res = engine
        .retract_assumption(
            &req.assumption_id,
            req.reason.as_deref().unwrap_or("retracted via HTTP"),
        )
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    Ok(Json(res))
}

async fn handle_explain_fact(
    State(engine): State<Arc<VaultEngine>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    let res = engine.explain_fact(&id).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(res))
}

async fn handle_record_access(
    State(engine): State<Arc<VaultEngine>>,
    Json(req): Json<RecordAccessReq>,
) -> Result<Json<Value>, StatusCode> {
    let n = engine
        .record_access(&req.item_ids)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(json!({ "recorded": n })))
}

async fn sync_head(State(engine): State<Arc<VaultEngine>>) -> Result<Json<Value>, StatusCode> {
    let head = engine
        .prolly_head()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(json!({ "root_hash": head })))
}

async fn sync_get_chunk(
    State(engine): State<Arc<VaultEngine>>,
    Path(hash): Path<String>,
) -> Result<Bytes, StatusCode> {
    match engine
        .prolly_get_chunk(&hash)
        .map_err(|_| StatusCode::BAD_REQUEST)?
    {
        Some(bytes) => Ok(Bytes::from(bytes)),
        None => Err(StatusCode::NOT_FOUND),
    }
}

async fn sync_put_chunk(
    State(engine): State<Arc<VaultEngine>>,
    Path(hash): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, StatusCode> {
    let stored = engine
        .prolly_put_chunk_checked(&hash, &body)
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    Ok(Json(json!({ "hash": stored })))
}

async fn sync_diff(
    State(engine): State<Arc<VaultEngine>>,
    Json(req): Json<SyncDiffReq>,
) -> Result<Json<Value>, StatusCode> {
    let diff = engine
        .prolly_diff(&req.remote_root)
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    Ok(Json(diff))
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
    Ok(Json(serde_json::to_value(res).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?))
}

async fn handle_slice_session(
    State(engine): State<Arc<VaultEngine>>,
    Path(id): Path<String>,
    Json(req): Json<SliceSessionReq>,
) -> Result<Json<Value>, StatusCode> {
    let res = engine
        .slice_session(
            &id,
            &req.target,
            req.max_tokens.unwrap_or(1200),
            req.max_hops.unwrap_or(2),
        )
        .map_err(|_| StatusCode::NOT_FOUND)?;
    Ok(Json(serde_json::to_value(res).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    async fn send_raw_get(addr: std::net::SocketAddr, path: &str, headers: &[(&str, &str)]) -> u16 {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let mut req = format!("GET {path} HTTP/1.0\r\n");
        for (k, v) in headers {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str("\r\n");
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut resp = String::new();
        stream.read_to_string(&mut resp).await.unwrap();
        let status_line = resp.lines().next().unwrap_or("");
        status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0)
    }

    async fn spawn_test_server(guard: HttpGuardConfig) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = build_router(Arc::new(VaultEngine::new("/tmp/mv-http-guard-test")), guard);
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (addr, handle)
    }

    #[tokio::test]
    async fn origin_and_host_guard_enforces_loopback_and_allowlists() {
        let guard = HttpGuardConfig {
            bind_host: "127.0.0.1".into(),
            allowed_origins: vec![],
            allowed_hosts: vec![],
        };
        let (addr, handle) = spawn_test_server(guard).await;

        assert_eq!(
            send_raw_get(addr, "/health", &[("Host", "127.0.0.1:8080")]).await,
            200
        );
        assert_eq!(
            send_raw_get(
                addr,
                "/health",
                &[("Host", "localhost:8080"), ("Origin", "http://localhost:3000")]
            )
            .await,
            200
        );
        assert_eq!(
            send_raw_get(
                addr,
                "/health",
                &[("Host", "127.0.0.1:8080"), ("Origin", "https://evil.example")]
            )
            .await,
            403
        );
        assert_eq!(
            send_raw_get(addr, "/health", &[("Host", "rebind.evil.example:8080")]).await,
            403
        );
        handle.abort();

        // Allowlist permits configured origin and still rejects others.
        let allow_guard = HttpGuardConfig {
            bind_host: "127.0.0.1".into(),
            allowed_origins: vec!["https://app.example.com".into()],
            allowed_hosts: vec![],
        };
        let (addr2, handle2) = spawn_test_server(allow_guard).await;
        assert_eq!(
            send_raw_get(
                addr2,
                "/health",
                &[
                    ("Host", "127.0.0.1:8080"),
                    ("Origin", "https://app.example.com")
                ]
            )
            .await,
            200
        );
        assert_eq!(
            send_raw_get(
                addr2,
                "/health",
                &[("Host", "127.0.0.1:8080"), ("Origin", "https://evil.example")]
            )
            .await,
            403
        );
        handle2.abort();
    }
}
