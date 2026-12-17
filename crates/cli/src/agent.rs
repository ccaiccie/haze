use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use haze_core::sign;
use haze_core::{ProbeKind, Step, Target};
use haze_probe::{Sampler, build};
use haze_store::Store;
use ring::rand::SecureRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use crate::run::{now_ms, sample_loop};

const ASSIGNMENT_PATH: &str = "/agent/v1/assignment";
const STEPS_PATH: &str = "/agent/v1/steps";
const ASSIGNMENT_CACHE: &str = "assignment.json";
const CURSOR_FILE: &str = "cursors.json";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_secs(5);

pub struct Options {
    pub server: String,
    pub name: String,
    pub key: PathBuf,
    pub data: PathBuf,
    pub duration: Option<Duration>,
    pub push_every: Duration,
    pub batch: usize,
}

pub struct Keygen {
    pub public_key: String,
    pub fingerprint: String,
}

pub fn keygen(out: &Path, force: bool) -> Result<Keygen> {
    if out.exists() && !force {
        bail!("{} exists, pass --force to replace it", out.display());
    }
    let mut seed = [0u8; 32];
    ring::rand::SystemRandom::new()
        .fill(&mut seed)
        .map_err(|_| anyhow!("the system random source failed"))?;
    let pair = Ed25519KeyPair::from_seed_unchecked(&seed)
        .map_err(|e| anyhow!("the key could not be made: {e}"))?;
    write_private(out, &format!("{}\n", sign::base64_encode(&seed)))?;
    let public = pair.public_key().as_ref();
    log::info!(
        "agent: wrote a new key to {}, fingerprint {}",
        out.display(),
        sign::fingerprint(public)
    );
    Ok(Keygen {
        public_key: sign::base64_encode(public),
        fingerprint: sign::fingerprint(public),
    })
}

fn write_private(path: &Path, text: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("writing {}", path.display()))?;
    file.write_all(text.as_bytes())?;
    Ok(())
}

pub fn load_key(path: &Path) -> Result<Ed25519KeyPair> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading the key {} (make one with `haze agent keygen`)", path.display()))?;
    let seed = sign::base64_decode(text.trim()).map_err(|e| anyhow!("{}: {e}", path.display()))?;
    Ed25519KeyPair::from_seed_unchecked(&seed)
        .map_err(|e| anyhow!("{} is not an Ed25519 seed: {e}", path.display()))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AssignedTarget {
    path: String,
    title: Option<String>,
    probe: String,
    host: Option<String>,
    url: Option<String>,
    name: Option<String>,
    record: Option<String>,
    method: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    step_ms: u64,
    pings: u32,
    timeout_ms: u64,
    family: Option<u8>,
    source: Option<String>,
    size: usize,
    tos: Option<u8>,
    port: Option<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Assignment {
    agent: String,
    targets: Vec<AssignedTarget>,
}

impl AssignedTarget {
    fn into_target(self) -> Result<Target, String> {
        let probe = ProbeKind::parse(&self.probe)?;
        Ok(Target {
            path: self.path,
            title: self.title,
            host: self.host,
            url: self.url,
            probe,
            step: Duration::from_millis(self.step_ms),
            pings: self.pings,
            timeout: Duration::from_millis(self.timeout_ms),
            family: self.family,
            source: self.source,
            size: self.size,
            tos: self.tos,
            port: self.port,
            name: self.name,
            record: self.record,
            method: self.method,
            allow_aggressive: false,
            hide_address: false,
            tags: self.tags,
            alerts: Vec::new(),
            depends: Vec::new(),
        })
    }
}

struct Client {
    http: reqwest::Client,
    server: String,
    name: String,
    key: Ed25519KeyPair,
}

impl Client {
    fn new(options: &Options, key: Ed25519KeyPair) -> Result<Client> {
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .pool_max_idle_per_host(0)
            .build()?;
        Ok(Client {
            http,
            server: options.server.trim_end_matches('/').to_string(),
            name: options.name.clone(),
            key,
        })
    }

    async fn send(&self, method: reqwest::Method, path: &str, body: Vec<u8>) -> Result<reqwest::Response> {
        let timestamp = now_ms();
        let mut nonce = [0u8; 16];
        ring::rand::SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| anyhow!("the system random source failed"))?;
        let nonce: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
        let signature = sign::sign(&self.key, method.as_str(), path, timestamp, &nonce, &body);
        let mut request = self
            .http
            .request(method, format!("{}{path}", self.server))
            .header("x-haze-agent", &self.name)
            .header("x-haze-timestamp", timestamp.to_string())
            .header("x-haze-nonce", nonce)
            .header("x-haze-signature", sign::base64_encode(&signature));
        if !body.is_empty() {
            request = request.header("content-type", "application/json").body(body);
        }
        Ok(request.send().await?)
    }

    async fn assignment(&self) -> Result<Assignment> {
        let response = self.send(reqwest::Method::GET, ASSIGNMENT_PATH, Vec::new()).await?;
        let status = response.status();
        if !status.is_success() {
            bail!("the server refused the assignment: {status} {}", response.text().await.unwrap_or_default());
        }
        Ok(response.json().await?)
    }

    async fn push(&self, target: &str, from: i64, steps: &[Step]) -> Result<i64> {
        let list: Vec<serde_json::Value> = steps
            .iter()
            .map(|s| {
                serde_json::json!({
                    "start_ms": s.start_ms,
                    "step_ms": s.step_ms,
                    "rtts_us": s.rtts.iter().map(|r| r.map(|d| d.as_micros() as u32)).collect::<Vec<_>>(),
                    "duplicates": s.duplicates,
                    "reordered": s.reordered,
                    "refused": s.refused,
                })
            })
            .collect();
        let to = steps.last().map(|s| s.start_ms).unwrap_or(from);
        let body = serde_json::to_vec(&serde_json::json!({
            "target": target,
            "cursor": { "from": from, "to": to },
            "steps": list,
        }))?;
        let response = self.send(reqwest::Method::POST, STEPS_PATH, body).await?;
        let status = response.status();
        if !status.is_success() {
            bail!("the server refused the batch for {target}: {status} {}", response.text().await.unwrap_or_default());
        }
        let json: serde_json::Value = response.json().await?;
        json["acknowledged"]
            .as_i64()
            .ok_or_else(|| anyhow!("the server's answer has no acknowledged cursor"))
    }
}

struct Cursors {
    path: PathBuf,
    map: BTreeMap<String, i64>,
}

impl Cursors {
    fn load(dir: &Path) -> Cursors {
        let path = dir.join(CURSOR_FILE);
        let map = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        Cursors { path, map }
    }

    fn get(&self, target: &str) -> i64 {
        self.map.get(target).copied().unwrap_or(-1)
    }

    fn set(&mut self, target: &str, cursor: i64) -> Result<()> {
        self.map.insert(target.to_string(), cursor);
        let temp = self.path.with_extension("tmp");
        std::fs::write(&temp, serde_json::to_vec(&self.map)?)?;
        std::fs::rename(&temp, &self.path)?;
        Ok(())
    }
}

async fn fetch_assignment(client: &Client, data: &Path, deadline: Option<Instant>) -> Result<Assignment> {
    let cache = data.join(ASSIGNMENT_CACHE);
    loop {
        match client.assignment().await {
            Ok(assignment) => {
                log::info!(
                    "agent {}: assigned {} targets by {}",
                    client.name,
                    assignment.targets.len(),
                    client.server
                );
                std::fs::write(&cache, serde_json::to_vec(&assignment)?)?;
                return Ok(assignment);
            }
            Err(e) => {
                log::warn!("agent {}: could not fetch the assignment: {e:#}", client.name);
                if let Some(cached) = std::fs::read(&cache)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Assignment>(&b).ok())
                {
                    log::info!(
                        "agent {}: using the cached assignment of {} targets",
                        client.name,
                        cached.targets.len()
                    );
                    return Ok(cached);
                }
                if deadline.is_some_and(|d| Instant::now() + RETRY > d) {
                    return Err(e);
                }
                tokio::time::sleep(RETRY).await;
            }
        }
    }
}

pub async fn run(options: Options) -> Result<()> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    std::fs::create_dir_all(&options.data)?;
    let key = load_key(&options.key)?;
    let started = Instant::now();
    let deadline = options.duration.map(|d| started + d);
    let client = Client::new(&options, key)?;
    log::info!(
        "haze agent {} starting, server {}, data in {}, pushing every {}s in batches of {}",
        options.name,
        options.server,
        options.data.display(),
        options.push_every.as_secs_f64(),
        options.batch
    );
    let assignment = fetch_assignment(&client, &options.data, deadline).await?;
    let targets: Vec<Target> = assignment
        .targets
        .into_iter()
        .filter_map(|t| {
            let path = t.path.clone();
            t.into_target()
                .inspect_err(|e| log::error!("agent: target {path} skipped: {e}"))
                .ok()
        })
        .collect();
    let store = Arc::new(Mutex::new(Store::open(&options.data)?));
    let mut workers = Vec::new();
    for target in targets.iter().cloned() {
        let store = store.clone();
        workers.push(tokio::spawn(async move {
            let probe = loop {
                match build(&target).await {
                    Ok(p) => break p,
                    Err(e) => {
                        log::error!("{}: {e}, retrying in {}s", target.path, RETRY.as_secs());
                        if deadline.is_some_and(|d| Instant::now() + RETRY > d) {
                            return;
                        }
                        tokio::time::sleep(RETRY).await;
                    }
                }
            };
            let sampler = Sampler::new(probe).jittered(target.probe.opens_connections());
            sample_loop(&target, &sampler, deadline, |step, _, _| {
                let store = store.clone();
                let path = target.path.clone();
                async move {
                    if let Err(e) = store.lock().unwrap().append(&path, &step) {
                        log::error!("{path}: could not store a step: {e}");
                    }
                }
            })
            .await;
        }));
    }
    let mut cursors = Cursors::load(&options.data);
    let mut done = false;
    let mut tick = tokio::time::interval(options.push_every);
    let probing = futures_util::future::join_all(workers);
    tokio::pin!(probing);
    while !done {
        tokio::select! {
            _ = tick.tick() => {}
            _ = &mut probing => done = true,
        }
        let horizon = if done { i64::MAX } else { now_ms() };
        for target in &targets {
            let settle = (target.step + target.timeout).as_millis() as i64;
            let upto = if done { i64::MAX } else { horizon - settle };
            if let Err(e) = push_target(&client, &store, &mut cursors, target, upto, options.batch).await {
                log::warn!(
                    "agent {}: push of {} failed, will back fill from {}: {e:#}",
                    client.name,
                    target.path,
                    cursors.get(&target.path)
                );
            }
        }
    }
    store.lock().unwrap().sync()?;
    Ok(())
}

async fn push_target(
    client: &Client,
    store: &Arc<Mutex<Store>>,
    cursors: &mut Cursors,
    target: &Target,
    upto_ms: i64,
    batch: usize,
) -> Result<()> {
    loop {
        let cursor = cursors.get(&target.path);
        let steps: Vec<Step> = {
            let store = store.lock().unwrap();
            store
                .steps(&target.path, cursor + 1, upto_ms.saturating_add(1))?
                .into_iter()
                .take(batch)
                .collect()
        };
        if steps.is_empty() {
            return Ok(());
        }
        let started = Instant::now();
        let acknowledged = client.push(&target.path, cursor, &steps).await?;
        cursors.set(&target.path, acknowledged)?;
        log::info!(
            "agent {}: pushed {} steps of {} up to {} in {}ms{}",
            client.name,
            steps.len(),
            target.path,
            acknowledged,
            started.elapsed().as_millis(),
            if steps.first().is_some_and(|s| s.start_ms - cursor > 2 * target.step.as_millis() as i64 && cursor >= 0) {
                " (back fill after a gap)"
            } else {
                ""
            }
        );
        if steps.len() < batch {
            return Ok(());
        }
    }
}
