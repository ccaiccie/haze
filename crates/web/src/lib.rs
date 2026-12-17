pub mod graph;
pub mod hub;

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::stream::{self, Stream};
use haze_core::config::Agent;
use haze_core::sign;
use haze_store::Store;
use serde::{Deserialize, Serialize};

use crate::graph::{Frame, GraphOptions, Series, Theme, vantage_of};
pub use crate::hub::Hub;

const DEFAULT_SPAN: i64 = 3 * 3_600_000;
const MAX_SPAN: i64 = 800 * 86_400_000;
const MAX_POINTS: i64 = 4000;
const RECENT_ALERTS: usize = 500;
const SERIES_TTL: Duration = Duration::from_secs(10);
const SERIES_CACHE_LIMIT: usize = 256;

pub type Shared = Arc<App>;

type SeriesKey = (String, i64, i64, i64);
type SeriesCache = Mutex<HashMap<SeriesKey, (Instant, Arc<Series>)>>;

static INDEX: &str = include_str!("../ui/dist/index.html");
static ICON: &str = include_str!("../ui/src/icon.svg");

#[derive(Clone)]
pub struct App {
    hub: Arc<Hub>,
    store: Arc<Mutex<Store>>,
    addresses: Arc<BTreeMap<String, String>>,
    series_cache: Arc<SeriesCache>,
    nonces: Arc<Nonces>,
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

pub fn router(hub: Arc<Hub>) -> std::io::Result<Router> {
    let store = Arc::new(Mutex::new(Store::open(hub.config().storage_dir.clone())?));
    let addresses: BTreeMap<String, String> = hub
        .config()
        .targets
        .iter()
        .filter_map(|t| {
            let shown = hub.config().shown_address(t, haze_core::address::resolve_system)?;
            Some((t.path.clone(), shown))
        })
        .collect();
    let nonces = Nonces::new(hub.config().agent_skew.saturating_mul(2));
    let app = App {
        hub,
        store,
        addresses: Arc::new(addresses),
        series_cache: Arc::default(),
        nonces: Arc::new(nonces),
    };
    Ok(Router::new()
        .route(
            "/",
            get(|| async { asset("text/html; charset=utf-8", INDEX) }),
        )
        .route("/icon.svg", get(|| async { asset("image/svg+xml", ICON) }))
        .route("/api/targets", get(targets))
        .route("/api/agents", get(agents))
        .route("/api/series/{*target}", get(series))
        .route("/api/graph/{*file}", get(graph))
        .route("/api/compare/{file}", get(compare))
        .route("/api/alerts", get(alerts))
        .route("/api/events", get(events))
        .route("/metrics", get(metrics))
        .route("/agent/v1/assignment", get(assignment))
        .route("/agent/v1/steps", post(steps))
        .with_state(app))
}

fn asset(kind: &'static str, body: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, kind),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        body,
    )
        .into_response()
}

pub struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, axum::Json(serde_json::json!({ "error": self.1 }))).into_response()
    }
}

#[derive(Debug)]
pub struct Refused {
    pub status: StatusCode,
    pub reason: String,
}

impl Refused {
    pub fn new(status: StatusCode, reason: impl Into<String>) -> Refused {
        Refused {
            status,
            reason: reason.into(),
        }
    }
}

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        (self.status, axum::Json(serde_json::json!({ "error": self.reason }))).into_response()
    }
}

struct Nonces {
    window: Duration,
    seen: Mutex<BTreeMap<(String, String), i64>>,
}

impl Nonces {
    fn new(window: Duration) -> Nonces {
        Nonces {
            window,
            seen: Mutex::new(BTreeMap::new()),
        }
    }

    fn claim(&self, agent: &str, nonce: &str, timestamp: i64, now: i64) -> Result<(), Refused> {
        let mut seen = self.seen.lock().unwrap();
        seen.retain(|_, at| now - *at < self.window.as_millis() as i64);
        if seen.contains_key(&(agent.to_string(), nonce.to_string())) {
            return Err(Refused::new(
                StatusCode::CONFLICT,
                format!("the nonce `{nonce}` was used by agent `{agent}` before"),
            ));
        }
        seen.insert((agent.to_string(), nonce.to_string()), timestamp);
        Ok(())
    }
}

fn header_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

fn authenticate(app: &App, request: &Request, body: &[u8]) -> Result<Arc<Agent>, Refused> {
    let path = request.uri().path().to_string();
    let method = request.method().clone();
    let refuse = |reason: Refused| {
        log::warn!("agent: refused {method} {path}: {}", reason.reason);
        reason
    };
    let name = header_value(request.headers(), "x-haze-agent")
        .filter(|n| !n.is_empty())
        .ok_or_else(|| {
            refuse(Refused::new(
                StatusCode::BAD_REQUEST,
                "a signed request carries its agent in x-haze-agent",
            ))
        })?;
    let agent = app
        .hub
        .config()
        .agent(name)
        .cloned()
        .map(Arc::new)
        .ok_or_else(|| {
            refuse(Refused::new(
                StatusCode::UNAUTHORIZED,
                format!("`{name}` is not an allowed agent"),
            ))
        })?;
    let timestamp = header_value(request.headers(), "x-haze-timestamp")
        .and_then(|v| v.parse::<i64>().ok())
        .ok_or_else(|| {
            refuse(Refused::new(
                StatusCode::BAD_REQUEST,
                "x-haze-timestamp is missing or not a number",
            ))
        })?;
    let nonce = header_value(request.headers(), "x-haze-nonce")
        .filter(|n| !n.is_empty())
        .ok_or_else(|| {
            refuse(Refused::new(
                StatusCode::BAD_REQUEST,
                "x-haze-nonce is missing",
            ))
        })?;
    let now = now_ms();
    let skew = app.hub.config().agent_skew.as_millis() as i64;
    if (timestamp - now).abs() > skew {
        return Err(refuse(Refused::new(
            StatusCode::FORBIDDEN,
            format!(
                "the timestamp is {}s outside the {}s the server accepts",
                (timestamp - now).abs() / 1000,
                skew / 1000
            ),
        )));
    }
    let text =
        header_value(request.headers(), "x-haze-signature").ok_or_else(|| {
            refuse(Refused::new(
                StatusCode::UNAUTHORIZED,
                "the request carries no signature",
            ))
        })?;
    let signature = sign::base64_decode(text).map_err(|e| {
        refuse(Refused::new(
            StatusCode::BAD_REQUEST,
            format!("x-haze-signature: {e}"),
        ))
    })?;
    sign::verify(
        agent.public_key.as_ref(),
        method.as_str(),
        &path,
        timestamp,
        nonce,
        body,
        &signature,
    )
    .map_err(|e| refuse(Refused::new(StatusCode::FORBIDDEN, e)))?;
    app.nonces.claim(&agent.name, nonce, timestamp, now).inspect_err(|e| {
        log::warn!("agent {}: refused {method} {path}: {}", agent.name, e.reason);
    })?;
    log::info!("agent {}: accepted {method} {path}", agent.name);
    Ok(agent)
}

async fn assignment(State(app): State<App>, request: Request) -> Response {
    let bytes = Vec::new();
    match authenticate(&app, &request, &bytes) {
        Ok(agent) => {
            let targets: Vec<serde_json::Value> = app
                .hub
                .config()
                .assigned_targets(&agent)
                .iter()
                .map(|t| {
                    serde_json::json!({
                        "path": t.path,
                        "title": t.title,
                        "probe": t.probe.name(),
                        "host": t.host,
                        "url": t.url,
                        "name": t.name,
                        "record": t.record,
                        "method": t.method,
                        "tags": t.tags,
                        "step_ms": t.step.as_millis(),
                        "pings": t.pings,
                        "timeout_ms": t.timeout.as_millis(),
                        "family": t.family,
                        "source": t.source,
                        "size": t.size,
                        "tos": t.tos,
                        "port": t.port,
                    })
                })
                .collect();
            axum::Json(serde_json::json!({ "agent": agent.name, "targets": targets })).into_response()
        }
        Err(e) => e.into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct Batch {
    target: String,
    #[serde(default)]
    cursor: Cursor,
    steps: Vec<BatchStep>,
}

#[derive(Debug, Default, Deserialize)]
struct Cursor {
    #[serde(default)]
    from: i64,
    #[serde(default)]
    to: i64,
}

#[derive(Debug, Deserialize)]
struct BatchStep {
    start_ms: i64,
    step_ms: u32,
    rtts_us: Vec<Option<u32>>,
    #[serde(default)]
    duplicates: u32,
    #[serde(default)]
    reordered: u32,
    #[serde(default)]
    refused: u32,
}

impl BatchStep {
    fn to_step(&self) -> haze_core::Step {
        haze_core::Step {
            start_ms: self.start_ms,
            step_ms: self.step_ms,
            rtts: self
                .rtts_us
                .iter()
                .map(|us| us.map(|us| Duration::from_micros(us as u64)))
                .collect(),
            duplicates: self.duplicates,
            reordered: self.reordered,
            refused: self.refused,
        }
    }
}

async fn steps(State(app): State<App>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let bytes = match axum::body::to_bytes(body, usize::MAX).await {
        Ok(bytes) => bytes,
        Err(e) => {
            return Refused::new(StatusCode::BAD_REQUEST, format!("the body could not be read: {e}"))
                .into_response()
        }
    };
    let agent = match authenticate(&app, &Request::from_parts(parts, Body::empty()), &bytes) {
        Ok(agent) => agent,
        Err(e) => return e.into_response(),
    };
    let batch: Batch = match serde_json::from_slice(&bytes) {
        Ok(batch) => batch,
        Err(e) => {
            return Refused::new(StatusCode::BAD_REQUEST, format!("the batch could not be read: {e}"))
                .into_response()
        }
    };
    let assigned = app
        .hub
        .config()
        .assigned_targets(&agent)
        .iter()
        .any(|t| t.path == batch.target);
    if !assigned {
        return Refused::new(
            StatusCode::FORBIDDEN,
            format!("agent `{}` is not assigned `{}`", agent.name, batch.target),
        )
        .into_response();
    }    let vantage = vantage_of(&batch.target, &agent.name);
    if batch.steps.len() > app.hub.config().agent_max_batch_steps {
        return Refused::new(
            StatusCode::BAD_REQUEST,
            format!(
                "a batch holds {} steps, over the {} the server accepts",
                batch.steps.len(),
                app.hub.config().agent_max_batch_steps
            ),
        )
        .into_response();
    }
    let mut stored = 0;
    let mut duplicate = false;
    for step in &batch.steps {
        let record = haze_store::encode(&step.to_step());
        let mut store = app.store.lock().unwrap();
        match store.contains(&vantage, &record) {
            Err(e) => {
                return Refused::new(
                    StatusCode::BAD_REQUEST,
                    format!("the step at {} could not be stored: {e}", step.start_ms),
                )
                .into_response()
            }
            Ok(true) => duplicate = true,
            Ok(false) => {
                if let Err(e) = store.append_raw(&vantage, &record) {
                    return Refused::new(
                        StatusCode::BAD_REQUEST,
                        format!("the step at {} could not be stored: {e}", step.start_ms),
                    )
                    .into_response();
                }
                stored += 1;
            }
        }
    }
    log::info!(
        "agent {}: accepted a batch of {} steps for {}, stored {} at {}, acknowledged {}, {} already stored",
        agent.name,
        batch.steps.len(),
        batch.target,
        stored,
        vantage,
        batch.cursor.to,
        if duplicate { "some" } else { "none" }
    );
    axum::Json(serde_json::json!({
        "target": batch.target,
        "stored": stored,
        "acknowledged": batch.cursor.to,
        "cursor": { "from": batch.cursor.from, "to": batch.cursor.to },
    }))
    .into_response()
}

fn error(status: StatusCode, message: impl Into<String>) -> ApiError {
    ApiError(status, message.into())
}

type Reply = Result<Response, ApiError>;

#[derive(Serialize)]
struct TargetView {
    path: String,
    title: Option<String>,
    probe: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    address: Option<String>,
    tags: Vec<String>,
    alerts: Vec<String>,
    depends: Vec<String>,
    step_ms: u64,
    pings: u32,
    status: &'static str,
    active: Vec<String>,
    last: Option<hub::LastStep>,
    backoff: Option<hub::BackingOff>,
}

const AGENT_WINDOW_MS: i64 = 3 * 3600 * 1000;

#[derive(serde::Serialize)]
struct VantageView {
    target: String,
    series: String,
    last_ms: Option<i64>,
    sent: u64,
    received: u64,
}

#[derive(serde::Serialize)]
struct AgentView {
    name: String,
    fingerprint: String,
    tags: Vec<String>,
    last_ms: Option<i64>,
    vantages: Vec<VantageView>,
}

async fn agents(State(app): State<App>) -> Reply {
    let store = app.store.clone();
    let hub = app.hub.clone();
    let now = now_ms();
    let list = tokio::task::spawn_blocking(move || {
        let store = store.lock().unwrap();
        let config = hub.config();
        config
            .agents
            .iter()
            .map(|agent| {
                let vantages: Vec<VantageView> = config
                    .assigned_targets(agent)
                    .into_iter()
                    .map(|t| {
                        let series = graph::vantage_of(&t.path, &agent.name);
                        let steps = store
                            .steps(&series, now - AGENT_WINDOW_MS, now + 1)
                            .unwrap_or_default();
                        VantageView {
                            target: t.path.clone(),
                            last_ms: steps.last().map(|s| s.start_ms),
                            sent: steps.iter().map(|s| s.rtts.len() as u64).sum(),
                            received: steps
                                .iter()
                                .map(|s| s.rtts.iter().flatten().count() as u64)
                                .sum(),
                            series,
                        }
                    })
                    .collect();
                AgentView {
                    name: agent.name.clone(),
                    fingerprint: agent.fingerprint(),
                    tags: agent.tags.clone(),
                    last_ms: vantages.iter().filter_map(|v| v.last_ms).max(),
                    vantages,
                }
            })
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let body = serde_json::json!({ "agents": list, "now": now }).to_string();
    Ok(([(header::CONTENT_TYPE, "application/json")], body).into_response())
}

async fn targets(State(app): State<App>) -> impl IntoResponse {
    let list: Vec<TargetView> = app
        .hub
        .config()
        .targets
        .iter()
        .map(|t| TargetView {
            path: t.path.clone(),
            title: t.title.clone(),
            probe: t.probe.name().to_string(),
            address: app.addresses.get(&t.path).cloned(),
            tags: t.tags.clone(),
            alerts: t.alerts.clone(),
            depends: t.depends.clone(),
            step_ms: t.step.as_millis() as u64,
            pings: t.pings,
            status: app.hub.status(&t.path),
            active: app.hub.active(&t.path),
            last: app.hub.last(&t.path),
            backoff: app.hub.backoff(&t.path),
        })
        .collect();
    axum::Json(serde_json::json!({ "targets": list, "now": now_ms() }))
}

#[derive(Debug, Default, Deserialize)]
pub struct Range {
    from: Option<i64>,
    to: Option<i64>,
    step: Option<i64>,
    w: Option<u32>,
    h: Option<u32>,
    theme: Option<String>,
    tz: Option<i64>,
    bare: Option<u8>,
    vantage: Option<u8>,
    targets: Option<String>,
}

struct Window {
    from: i64,
    to: i64,
    step: i64,
}

impl App {
    fn known(&self, target: &str) -> Result<(), ApiError> {
        if haze_store::check_path(target).is_err() {
            return Err(error(
                StatusCode::BAD_REQUEST,
                format!("`{target}` is not a target path"),
            ));
        }
        let configured = self.hub.config().target(target).is_some();
        let stored = self.store.lock().unwrap().root().join(target).is_dir();
        if !(configured || stored) {
            return Err(error(
                StatusCode::NOT_FOUND,
                format!("no target `{target}`"),
            ));
        }
        Ok(())
    }

    fn min_step(&self, target: &str) -> i64 {
        self.hub
            .config()
            .target(target)
            .map(|t| t.step.as_millis() as i64)
            .unwrap_or(60_000)
    }

    fn window(&self, range: &Range, min_step: i64) -> Result<Window, ApiError> {
        let to = range.to.unwrap_or_else(now_ms);
        let from = range.from.unwrap_or(to - DEFAULT_SPAN);
        if from >= to {
            return Err(error(StatusCode::BAD_REQUEST, "from must be before to"));
        }
        if to - from > MAX_SPAN {
            return Err(error(
                StatusCode::BAD_REQUEST,
                "the range is longer than 800 days",
            ));
        }
        let floor = ((to - from) / MAX_POINTS).max(1000);
        let step = match range.step {
            Some(step) => step.max(floor),
            None => graph::choose_step(to - from, range.w.unwrap_or(900), min_step).max(floor),
        };
        Ok(Window { from, to, step })
    }

    async fn series(&self, target: &str, window: &Window) -> Result<Arc<Series>, ApiError> {
        let key = (target.to_string(), window.from, window.to, window.step);
        if let Some((at, hit)) = self.series_cache.lock().unwrap().get(&key)
            && at.elapsed() < SERIES_TTL
        {
            return Ok(hit.clone());
        }
        let store = self.store.clone();
        let name = target.to_string();
        let (from, to, step) = (window.from, window.to, window.step);
        let series = tokio::task::spawn_blocking(move || {
            let store = store.lock().unwrap();
            graph::series(&store, &name, from, to, step)
        })
        .await
        .map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let series = Arc::new(series);
        let mut cache = self.series_cache.lock().unwrap();
        cache.retain(|_, (at, _)| at.elapsed() < SERIES_TTL);
        if cache.len() >= SERIES_CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(key, (Instant::now(), series.clone()));
        Ok(series)
    }

    async fn vantages(&self, target: &str) -> Result<Vec<String>, ApiError> {
        let store = self.store.clone();
        let name = target.to_string();
        tokio::task::spawn_blocking(move || {
            let store = store.lock().unwrap();
            graph::vantages(&store, &name)
        })
        .await
        .map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
    }
}

fn graph_options(range: &Range) -> GraphOptions {
    let (w, h) = (range.w.unwrap_or(900), range.h.unwrap_or(260));
    let bare = range.bare.unwrap_or(0) == 1;
    GraphOptions {
        frame: if bare {
            Frame::bare(w, h)
        } else {
            Frame::new(w, h)
        },
        theme: Theme::parse(range.theme.as_deref()),
        offset_min: range.tz.unwrap_or(0).clamp(-14 * 60, 14 * 60),
        bare,
    }
}

fn cache_control(step: i64) -> String {
    format!("max-age={}", (step / 1000).clamp(1, 300))
}

fn etag_of(body: &str, step: i64) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    body.hash(&mut hasher);
    step.hash(&mut hasher);
    format!("\"{:016x}\"", hasher.finish())
}

fn cached(headers: &HeaderMap, content_type: &'static str, step: i64, body: String) -> Response {
    let etag = etag_of(&body, step);
    let fresh = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == etag));
    let control = cache_control(step);
    if fresh {
        return (
            StatusCode::NOT_MODIFIED,
            [(header::ETAG, etag), (header::CACHE_CONTROL, control)],
        )
            .into_response();
    }
    (
        [
            (header::CONTENT_TYPE, content_type.to_string()),
            (header::ETAG, etag),
            (header::CACHE_CONTROL, control),
        ],
        body,
    )
        .into_response()
}

fn image(headers: &HeaderMap, file: &str, step: i64, svg: String) -> Reply {
    if file.ends_with(".png") {
        let png = graph::png(&svg).map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        return Ok(([(header::CONTENT_TYPE, "image/png")], png).into_response());
    }
    Ok(cached(headers, "image/svg+xml", step, svg))
}

fn split_image(file: &str) -> Option<&str> {
    file.strip_suffix(".svg")
        .or_else(|| file.strip_suffix(".png"))
}

async fn series(
    State(app): State<App>,
    headers: HeaderMap,
    Path(target): Path<String>,
    Query(range): Query<Range>,
) -> Reply {
    app.known(&target)?;
    let window = app.window(&range, app.min_step(&target))?;
    let body = serde_json::to_string(&*app.series(&target, &window).await?)
        .map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(cached(&headers, "application/json", window.step, body))
}

async fn graph(
    State(app): State<App>,
    headers: HeaderMap,
    Path(file): Path<String>,
    Query(range): Query<Range>,
) -> Reply {
    let target = split_image(&file)
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "graphs end in .svg or .png"))?;
    app.known(target)?;
    let window = app.window(&range, app.min_step(target))?;
    let series = app.series(target, &window).await?;
    let mut vantages = Vec::new();
    if range.vantage.unwrap_or(0) == 1 {
        let colours = graph::compare_colours();
        for (index, name) in app.vantages(target).await?.iter().enumerate() {
            let extra = app.series(name, &window).await?;
            vantages.push((name.clone(), colours[index % colours.len()], extra));
        }
    }
    let mut svg = graph::smoke_svg(&series, &graph_options(&range));
    if !vantages.is_empty() {
        let options = graph_options(&range);
        let mut overlay = String::new();
        for (name, colour, extra) in &vantages {
            overlay.push_str(&graph::vantage_svg(extra, name, colour, &options));
        }
        if let Some(at) = svg.rfind("</svg>") {
            svg.insert_str(at, &overlay);
        }
    }
    image(&headers, &file, window.step, svg)
}

async fn compare(
    State(app): State<App>,
    headers: HeaderMap,
    Path(file): Path<String>,
    Query(range): Query<Range>,
) -> Reply {
    if split_image(&file) != Some("graph") {
        return Err(error(
            StatusCode::NOT_FOUND,
            "use /api/compare/graph.svg or graph.png",
        ));
    }
    let names: Vec<String> = range
        .targets
        .as_deref()
        .unwrap_or_default()
        .split(',')
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect();
    if names.is_empty() || names.len() > crate::graph::MAX_COMPARE {
        return Err(error(
            StatusCode::BAD_REQUEST,
            format!("compare 1 to {} targets", crate::graph::MAX_COMPARE),
        ));
    }
    for name in &names {
        app.known(name)?;
    }
    let min_step = names
        .iter()
        .map(|n| app.min_step(n))
        .max()
        .unwrap_or(60_000);
    let window = app.window(&range, min_step)?;
    let mut list = Vec::new();
    for name in &names {
        list.push((*app.series(name, &window).await?).clone());
    }
    image(
        &headers,
        &file,
        window.step,
        graph::compare_svg(&list, &graph_options(&range)),
    )
}

#[derive(Deserialize)]
struct AlertQuery {
    target: Option<String>,
}

async fn alerts(State(app): State<App>, Query(query): Query<AlertQuery>) -> impl IntoResponse {
    let mut history = app.hub.history();
    if let Some(target) = &query.target {
        history.retain(|r| &r.target == target);
    }
    let incidents = hub::incidents(&history);
    let recent: Vec<_> = history.iter().rev().take(RECENT_ALERTS).cloned().collect();
    axum::Json(serde_json::json!({ "incidents": incidents, "history": recent }))
}

async fn events(State(app): State<App>) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let receiver = app.hub.subscribe();
    let hello = Event::default().event("hello").data(now_ms().to_string());
    let updates = stream::unfold(receiver, |mut rx| async move {
        let event = match rx.recv().await {
            Ok(data) => Event::default().event("update").data(data),
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                Event::default().event("resync").data("")
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
        };
        Some((Ok(event), rx))
    });
    let stream = futures_util::StreamExt::chain(stream::iter([Ok(hello)]), updates);
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}

async fn metrics(State(app): State<App>) -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            "application/openmetrics-text; version=1.0.0; charset=utf-8",
        )],
        app.hub.metrics(),
    )
}
