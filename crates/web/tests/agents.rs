use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use futures_util::FutureExt;
use haze_core::sign;
use haze_core::Config;
use haze_store::Store;
use haze_web::{Hub, router};
use http_body_util::BodyExt;
use ring::signature::{Ed25519KeyPair, KeyPair};
use tower::ServiceExt;

const MINUTE: i64 = 60_000;
const KEY_SEED: u8 = 40;

fn pair(seed: u8) -> Ed25519KeyPair {
    Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap()
}

fn key_text(seed: u8) -> String {
    sign::base64_encode(pair(seed).public_key().as_ref())
}

static OFFICE_KEY: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();

fn office_key() -> &'static [u8] {
    OFFICE_KEY.get_or_init(|| pair(2).public_key().as_ref().to_vec())
}

fn config(dir: &std::path::Path) -> Config {
    Config::parse(&format!(
        r#"
[storage]
dir = "{}"

[agents]
max_batch_steps = 100

[[agents.list]]
name = "edge"
public_key = "{}"
tags = ["dns"]

[[agents.list]]
name = "office"
public_key = "{}"
tags = ["web"]

[targets.dns]
tags = ["dns"]

[targets.dns.one]
host = "192.0.2.1"

[targets.dns.two]
host = "192.0.2.2"

[targets.web.site]
url = "https://example.com/"
tags = ["web"]
"#,
        dir.display(),
        key_text(KEY_SEED),
        sign::base64_encode(office_key())
    ))
    .unwrap()
}

fn batch(target: &str, start_ms: i64, count: usize) -> Vec<u8> {
    let steps: Vec<serde_json::Value> = (0..count)
        .map(|i| {
            serde_json::json!({
                "start_ms": start_ms + i as i64 * MINUTE,
                "step_ms": 60_000,
                "rtts_us": [5000, 5100, 5200, null, 5400],
                "duplicates": 0,
                "reordered": 0,
                "refused": 0,
            })
        })
        .collect();
    serde_json::to_vec(&serde_json::json!({
        "target": target,
        "cursor": { "from": 0, "to": count.saturating_sub(1) },
        "steps": steps,
    }))
    .unwrap()
}

struct Signed {
    method: &'static str,
    uri: String,
    body: Vec<u8>,
    timestamp: i64,
    nonce: String,
    agent: &'static str,
    key: &'static Ed25519KeyPair,
    break_signature: bool,
}

fn post(
    uri: &str,
    body: Vec<u8>,
    agent: &'static str,
    key: &'static Ed25519KeyPair,
    timestamp: i64,
    nonce: &str,
) -> Signed {
    Signed {
        method: "POST",
        uri: uri.to_string(),
        body,
        timestamp,
        nonce: nonce.to_string(),
        agent,
        key,
        break_signature: false,
    }
}

fn get(
    uri: &str,
    agent: &'static str,
    key: &'static Ed25519KeyPair,
    timestamp: i64,
    nonce: &str,
) -> Signed {
    Signed {
        method: "GET",
        uri: uri.to_string(),
        body: Vec::new(),
        timestamp,
        nonce: nonce.to_string(),
        agent,
        key,
        break_signature: false,
    }
}

fn send(app: &axum::Router, signed: &Signed) -> (StatusCode, serde_json::Value) {
    let mut signature =
        sign::sign(signed.key, signed.method, &signed.uri, signed.timestamp, &signed.nonce, &signed.body);
    if signed.break_signature {
        signature[0] ^= 0xff;
    }
    let request = Request::builder()
        .method(signed.method)
        .uri(&signed.uri)
        .header("x-haze-agent", signed.agent)
        .header("x-haze-timestamp", signed.timestamp.to_string())
        .header("x-haze-nonce", &signed.nonce)
        .header("x-haze-signature", sign::base64_encode(&signature))
        .body(Body::from(signed.body.clone()))
        .unwrap();
    let response = app
        .clone()
        .oneshot(request)
        .now_or_never()
        .expect("the router answers without waiting")
        .expect("the router answers");
    let status = response.status();
    let body = response
        .into_body()
        .collect()
        .now_or_never()
        .expect("the body is already there")
        .expect("the body is complete")
        .to_bytes()
        .to_vec();
    (
        status,
        serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null),
    )
}

struct Fixture {
    _dir: tempfile::TempDir,
    app: axum::Router,
    now: i64,
    edge: &'static Ed25519KeyPair,
    office: &'static Ed25519KeyPair,
}

static EDGE: std::sync::OnceLock<Ed25519KeyPair> = std::sync::OnceLock::new();
static OFFICE: std::sync::OnceLock<Ed25519KeyPair> = std::sync::OnceLock::new();

fn edge() -> &'static Ed25519KeyPair {
    EDGE.get_or_init(|| pair(KEY_SEED))
}

fn office() -> &'static Ed25519KeyPair {
    OFFICE.get_or_init(|| pair(2))
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path());
    let now = haze_web::now_ms();
    let hub = Arc::new(Hub::new(config, dir.path(), now).unwrap());
    let app = router(hub).unwrap();
    Fixture {
        _dir: dir,
        app,
        now,
        edge: edge(),
        office: office(),
    }
}

#[tokio::test]
async fn a_valid_signed_batch_is_stored_and_acknowledged() {
    let f = fixture();
    let start = f.now - 3 * MINUTE;
    let body = batch("dns/one", start, 3);
    let (status, json) = send(
        &f.app,
        &post("/agent/v1/steps", body, "edge", f.edge, f.now, "nonce-one"),
    );
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["acknowledged"], 2, "{json}");
    assert_eq!(json["stored"], 3, "{json}");

    let store = Store::open(f._dir.path()).unwrap();
    let steps = store.steps("dns/one@edge", start, start + 3 * MINUTE).unwrap();
    assert_eq!(steps.len(), 3);
    assert_eq!(steps[0].start_ms, start);
    assert_eq!(steps[0].rtts.len(), 5);
    assert_eq!(steps[0].rtts[0], Some(Duration::from_micros(5000)));
    assert_eq!(steps[0].rtts[3], None);
    let found = store.targets().unwrap();
    assert!(found.contains(&"dns/one@edge".to_string()), "{found:?}");
    assert!(!found.contains(&"dns/one".to_string()), "{found:?}");
}

#[tokio::test]
async fn a_repeated_batch_changes_nothing() {
    let f = fixture();
    let start = f.now - 3 * MINUTE;
    let body = batch("dns/one", start, 3);
    let first = send(
        &f.app,
        &post(
            "/agent/v1/steps",
            body.clone(),
            "edge",
            f.edge,
            f.now,
            "nonce-repeat",
        ),
    );
    assert_eq!(first.0, StatusCode::OK, "{first:?}");
    let second = send(
        &f.app,
        &post("/agent/v1/steps", body, "edge", f.edge, f.now, "nonce-repeat-2"),
    );
    assert_eq!(second.0, StatusCode::OK, "{second:?}");
    assert_eq!(second.1["acknowledged"], first.1["acknowledged"]);
    assert_eq!(second.1["stored"], 0, "a repeated batch stores nothing");

    let store = Store::open(f._dir.path()).unwrap();
    let steps = store.steps("dns/one@edge", start, start + 3 * MINUTE).unwrap();
    assert_eq!(steps.len(), 3, "the batch is stored once");
}

#[tokio::test]
async fn a_bad_signature_is_refused() {
    let f = fixture();
    let mut signed = post(
        "/agent/v1/steps",
        batch("dns/one", f.now - MINUTE, 1),
        "edge",
        f.edge,
        f.now,
        "nonce-bad",
    );
    signed.break_signature = true;
    let (status, json) = send(&f.app, &signed);
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert!(json["error"].as_str().unwrap().contains("signature"), "{json}");
    let store = Store::open(f._dir.path()).unwrap();
    assert!(store.steps("dns/one@edge", 0, f.now).unwrap().is_empty());
}

#[tokio::test]
async fn an_unknown_key_is_refused() {
    let f = fixture();
    let (status, json) = send(
        &f.app,
        &post(
            "/agent/v1/steps",
            batch("dns/one", f.now - MINUTE, 1),
            "ghost",
            f.edge,
            f.now,
            "nonce-unknown",
        ),
    );
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{json}");
    assert!(json["error"].as_str().unwrap().contains("agent"), "{json}");
}

#[tokio::test]
async fn a_batch_over_the_setting_is_refused() {
    let f = fixture();
    let body = batch("dns/one", f.now - 200 * MINUTE, 200);
    let (status, json) = send(
        &f.app,
        &post("/agent/v1/steps", body, "edge", f.edge, f.now, "nonce-big"),
    );
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert!(
        json["error"]
            .as_str()
            .unwrap()
            .contains("over the 100 the server accepts"),
        "{json}"
    );
}

#[tokio::test]
async fn a_stale_timestamp_is_refused() {
    let f = fixture();
    let body = batch("dns/one", f.now - MINUTE, 1);
    let (status, json) = send(
        &f.app,
        &post(
            "/agent/v1/steps",
            body.clone(),
            "edge",
            f.edge,
            f.now - 3_600_000,
            "nonce-stale",
        ),
    );
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert!(json["error"].as_str().unwrap().contains("timestamp"), "{json}");
    let (status, json) = send(
        &f.app,
        &post(
            "/agent/v1/steps",
            body,
            "edge",
            f.edge,
            f.now + 3_600_000,
            "nonce-future",
        ),
    );
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert!(json["error"].as_str().unwrap().contains("timestamp"), "{json}");
}

#[tokio::test]
async fn a_replayed_nonce_is_refused() {
    let f = fixture();
    let body = batch("dns/one", f.now - MINUTE, 1);
    let first = send(
        &f.app,
        &post("/agent/v1/steps", body.clone(), "edge", f.edge, f.now, "nonce-replay"),
    );
    assert_eq!(first.0, StatusCode::OK, "{first:?}");
    let again = send(
        &f.app,
        &post("/agent/v1/steps", body, "edge", f.edge, f.now, "nonce-replay"),
    );
    assert_eq!(again.0, StatusCode::CONFLICT, "{again:?}");
    assert!(again.1["error"].as_str().unwrap().contains("nonce"), "{again:?}");
}

#[tokio::test]
async fn an_agent_only_gets_the_targets_its_tags_match() {
    let f = fixture();
    let (status, json) = send(
        &f.app,
        &get("/agent/v1/assignment", "edge", f.edge, f.now, "nonce-assignment"),
    );
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["agent"], "edge");
    let paths: Vec<&str> = json["targets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["dns/one", "dns/two"], "{json}");
    let one = &json["targets"][0];
    assert_eq!(one["probe"], "icmp");
    assert_eq!(one["step_ms"], 60_000);
    assert_eq!(one["pings"], 20);
    assert_eq!(one["timeout_ms"], 2000);

    let (status, json) = send(
        &f.app,
        &get("/agent/v1/assignment", "office", f.office, f.now, "nonce-office"),
    );
    assert_eq!(status, StatusCode::OK, "{json}");
    let paths: Vec<&str> = json["targets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["web/site"], "{json}");
}

#[tokio::test]
async fn a_batch_for_a_target_the_agent_was_not_assigned_is_refused() {
    let f = fixture();
    let (status, json) = send(
        &f.app,
        &post(
            "/agent/v1/steps",
            batch("web/site", f.now - MINUTE, 1),
            "edge",
            f.edge,
            f.now,
            "nonce-not-mine",
        ),
    );
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert!(json["error"].as_str().unwrap().contains("web/site"), "{json}");
    let store = Store::open(f._dir.path()).unwrap();
    assert!(store.steps("web/site@edge", 0, f.now).unwrap().is_empty());
}

#[tokio::test]
async fn the_graph_shows_a_vantage_point_as_its_own_series() {
    let f = fixture();
    let start = f.now - 3 * MINUTE;
    let (status, _) = send(
        &f.app,
        &post(
            "/agent/v1/steps",
            batch("dns/one", start, 3),
            "edge",
            f.edge,
            f.now,
            "nonce-graph",
        ),
    );
    assert_eq!(status, StatusCode::OK);

    let uri = format!("/api/graph/dns/one.svg?from={start}&to={}&w=640&h=200&vantage=1", f.now);
    let svg = graph(&f.app, &uri).await;
    assert!(svg.contains("dns/one@edge"), "the vantage point is named");
    assert!(
        svg.contains("#4cc9f0"),
        "the vantage point has its own colour"
    );

    let svg = graph(&f.app, &uri.replace("&vantage=1", "")).await;
    assert!(!svg.contains("dns/one@edge"), "a plain target is unchanged");
}

#[tokio::test]
async fn the_agents_view_lists_each_agent_with_its_series_per_target() {
    let f = fixture();
    let start = f.now - 3 * MINUTE;
    let (status, _) = send(
        &f.app,
        &post("/agent/v1/steps", batch("dns/one", start, 3), "edge", f.edge, f.now, "nonce-view"),
    );
    assert_eq!(status, StatusCode::OK);
    let response = f
        .app
        .clone()
        .oneshot(Request::builder().uri("/api/agents").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let agents = json["agents"].as_array().unwrap();
    let names: Vec<&str> = agents.iter().map(|a| a["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["edge", "office"], "{json}");
    let edge = &agents[0];
    assert!(edge["fingerprint"].as_str().unwrap().len() > 8);
    let series: Vec<&str> = edge["vantages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["series"].as_str().unwrap())
        .collect();
    assert_eq!(series, ["dns/one@edge", "dns/two@edge"], "{json}");
    assert_eq!(edge["vantages"][0]["sent"], 15);
    assert_eq!(edge["vantages"][0]["received"], 12);
    assert!(edge["vantages"][0]["last_ms"].is_number());
    assert!(edge["vantages"][1]["last_ms"].is_null());
    assert!(agents[1]["last_ms"].is_null());
}

async fn graph(app: &axum::Router, uri: &str) -> String {
    let response = app
        .clone()
        .oneshot(Request::get(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    String::from_utf8(
        response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap()
}

#[tokio::test]
async fn refused_requests_are_logged_without_the_signature_or_the_key() {
    let f = fixture();
    let lines = crate::log_capture::capture();
    let body = batch("dns/one", f.now - MINUTE, 1);
    let mut signed = post("/agent/v1/steps", body.clone(), "edge", f.edge, f.now, "nonce-log");
    signed.break_signature = true;
    assert_eq!(send(&f.app, &signed).0, StatusCode::FORBIDDEN);
    let (status, _) = send(
        &f.app,
        &post(
            "/agent/v1/steps",
            body,
            "ghost",
            f.edge,
            f.now,
            "nonce-log-2",
        ),
    );
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let seen = lines.lines();
    assert!(
        seen.iter().any(|l| l.contains("refused") && l.contains("signature")),
        "{seen:?}"
    );
    assert!(
        seen.iter().any(|l| l.contains("refused") && l.contains("agent")),
        "{seen:?}"
    );
    let key = f.edge.public_key().as_ref();
    let mut signature =
        sign::sign(f.edge, "POST", "/agent/v1/steps", f.now, "nonce-log", b"{}");
    signature[0] ^= 0xff;
    for text in [
        sign::base64_encode(key),
        sign::base64_encode(&signature),
        sign::base64_encode(&key[..8]),
        format!("{:02x}{:02x}", key[0], key[1]),
    ] {
        for line in &seen {
            assert!(!line.contains(&text), "`{text}` is in a log line: {line}");
        }
    }
}

mod log_capture {
    use std::sync::{Mutex, OnceLock};

    static LINES: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

    struct Recorder;

    impl log::Log for Recorder {
        fn enabled(&self, _metadata: &log::Metadata) -> bool {
            true
        }

        fn log(&self, record: &log::Record) {
            LINES
                .get_or_init(Default::default)
                .lock()
                .unwrap()
                .push(record.args().to_string());
        }

        fn flush(&self) {}
    }

    pub struct Lines;

    impl Lines {
        pub fn lines(&self) -> Vec<String> {
            LINES
                .get_or_init(Default::default)
                .lock()
                .unwrap()
                .clone()
        }
    }

    pub fn capture() -> Lines {
        let _ = log::set_boxed_logger(Box::new(Recorder));
        log::set_max_level(log::LevelFilter::Trace);
        Lines
    }
}