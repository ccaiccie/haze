use std::collections::BTreeMap;
use std::time::Duration;

use serde::Deserialize;

use crate::duration::parse_duration;
use crate::matcher::{AlertPolicy, Matcher};
use crate::sign;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub probe: Option<String>,
    pub step: Option<String>,
    pub pings: Option<u32>,
    pub timeout: Option<String>,
    pub family: Option<u8>,
    pub source: Option<String>,
    pub size: Option<usize>,
    pub tos: Option<u8>,
    pub port: Option<u16>,
    pub name: Option<String>,
    pub record: Option<String>,
    pub method: Option<String>,
    pub allow_aggressive: Option<bool>,
    pub hide_address: Option<bool>,
}

impl Settings {
    fn layered_over(&self, parent: &Settings) -> Settings {
        Settings {
            probe: self.probe.clone().or_else(|| parent.probe.clone()),
            step: self.step.clone().or_else(|| parent.step.clone()),
            pings: self.pings.or(parent.pings),
            timeout: self.timeout.clone().or_else(|| parent.timeout.clone()),
            family: self.family.or(parent.family),
            source: self.source.clone().or_else(|| parent.source.clone()),
            size: self.size.or(parent.size),
            tos: self.tos.or(parent.tos),
            port: self.port.or(parent.port),
            name: self.name.clone().or_else(|| parent.name.clone()),
            record: self.record.clone().or_else(|| parent.record.clone()),
            method: self.method.clone().or_else(|| parent.method.clone()),
            allow_aggressive: self.allow_aggressive.or(parent.allow_aggressive),
            hide_address: self.hide_address.or(parent.hide_address),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlertRule {
    pub when: String,
    pub clear_after: Option<usize>,
    pub baseline_steps: Option<usize>,
    pub comment: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Storage {
    pub dir: String,
    pub retention_days: Option<u32>,
    pub log_retention: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Web {
    pub listen: Option<String>,
    pub show_addresses: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Agents {
    #[serde(default)]
    pub list: Vec<RawAgent>,
    pub max_batch_steps: Option<usize>,
    pub skew: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawAgent {
    pub name: String,
    pub public_key: String,
    #[serde(default)]
    pub tags: Vec<String>,
}

impl Agents {
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }
}

#[derive(Clone, Debug)]
pub struct Agent {
    pub name: String,
    pub public_key: [u8; ring::signature::ED25519_PUBLIC_KEY_LEN],
    pub tags: Vec<String>,
}

impl Agent {
    pub fn fingerprint(&self) -> String {
        sign::fingerprint(&self.public_key)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShowAddresses {
    #[default]
    All,
    Public,
    None,
}

impl ShowAddresses {
    pub fn parse(text: &str) -> Result<Self, String> {
        match text {
            "all" => Ok(ShowAddresses::All),
            "public" => Ok(ShowAddresses::Public),
            "none" => Ok(ShowAddresses::None),
            other => Err(format!(
                "[web] show_addresses `{other}` is not all, public or none"
            )),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NotifyRoute {
    pub kind: String,
    pub url: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub token: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawConfig {
    #[serde(default)]
    pub defaults: Settings,
    pub storage: Option<Storage>,
    pub web: Option<Web>,
    #[serde(default)]
    pub agents: Agents,
    #[serde(default)]
    pub notify: Vec<NotifyRoute>,
    #[serde(default)]
    pub alerts: BTreeMap<String, AlertRule>,
    #[serde(default)]
    pub targets: toml::Table,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeKind {
    Icmp,
    Tcp,
    Udp,
    Http,
    Dns,
    Smtp,
}

impl ProbeKind {
    pub fn parse(name: &str) -> Result<Self, String> {
        Ok(match name {
            "icmp" | "ping" => ProbeKind::Icmp,
            "tcp" => ProbeKind::Tcp,
            "udp" => ProbeKind::Udp,
            "http" | "https" => ProbeKind::Http,
            "dns" => ProbeKind::Dns,
            "smtp" => ProbeKind::Smtp,
            other => {
                return Err(format!(
                    "`{other}` is not a probe (icmp, tcp, udp, http, dns, smtp)"
                ));
            }
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            ProbeKind::Icmp => "icmp",
            ProbeKind::Tcp => "tcp",
            ProbeKind::Udp => "udp",
            ProbeKind::Http => "http",
            ProbeKind::Dns => "dns",
            ProbeKind::Smtp => "smtp",
        }
    }

    pub fn default_pings(self) -> u32 {
        match self {
            ProbeKind::Icmp | ProbeKind::Udp => MAX_PINGS,
            ProbeKind::Dns => 5,
            ProbeKind::Tcp => 3,
            ProbeKind::Http | ProbeKind::Smtp => 1,
        }
    }

    pub fn opens_connections(self) -> bool {
        matches!(self, ProbeKind::Tcp | ProbeKind::Http | ProbeKind::Smtp)
    }
}

#[derive(Clone, Debug)]
pub struct Alert {
    pub name: String,
    pub matcher: Matcher,
    pub policy: AlertPolicy,
    pub comment: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Target {
    pub path: String,
    pub title: Option<String>,
    pub host: Option<String>,
    pub url: Option<String>,
    pub probe: ProbeKind,
    pub step: Duration,
    pub pings: u32,
    pub timeout: Duration,
    pub family: Option<u8>,
    pub source: Option<String>,
    pub size: usize,
    pub tos: Option<u8>,
    pub port: Option<u16>,
    pub name: Option<String>,
    pub record: Option<String>,
    pub method: Option<String>,
    pub allow_aggressive: bool,
    pub hide_address: bool,
    pub tags: Vec<String>,
    pub alerts: Vec<String>,
    pub depends: Vec<String>,
}

impl Target {
    pub fn destination(&self) -> String {
        if let Some(url) = &self.url {
            let (secure, rest) = match url.split_once("://") {
                Some((scheme, rest)) => (matches!(scheme, "https" | "wss"), rest),
                None => (false, url.as_str()),
            };
            let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
            let has_port = match authority.rfind(']') {
                Some(end) => authority[end..].contains(':'),
                None => authority.contains(':'),
            };
            let port = if secure { 443 } else { 80 };
            return if has_port {
                authority.to_ascii_lowercase()
            } else {
                format!("{}:{port}", authority.to_ascii_lowercase())
            };
        }
        let host = self
            .host
            .as_deref()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let port = self.port.or(match self.probe {
            ProbeKind::Dns => Some(53),
            ProbeKind::Smtp => Some(25),
            _ => None,
        });
        match port {
            Some(port) if host.contains(':') => format!("[{host}]:{port}"),
            Some(port) => format!("{host}:{port}"),
            None => host,
        }
    }

    pub fn address(&self) -> Option<String> {
        match (&self.url, &self.host, self.port) {
            (Some(url), _, _) => Some(url.clone()),
            (None, Some(host), Some(port)) if host.contains(':') => {
                Some(format!("[{host}]:{port}"))
            }
            (None, Some(host), Some(port)) => Some(format!("{host}:{port}")),
            (None, Some(host), None) => Some(host.clone()),
            _ => None,
        }
    }

    pub fn per_minute(&self) -> f64 {
        self.pings as f64 * 60.0 / self.step.as_secs_f64()
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub storage_dir: String,
    pub retention_days: u32,
    pub log_retention: Duration,
    pub listen: Option<String>,
    pub show_addresses: ShowAddresses,
    pub agents: Vec<Agent>,
    pub agent_skew: Duration,
    pub agent_max_batch_steps: usize,
    pub notify: Vec<NotifyRoute>,
    pub alerts: BTreeMap<String, Alert>,
    pub targets: Vec<Target>,
}

pub const DEFAULT_LOG_RETENTION: Duration = Duration::from_secs(7 * 86_400);
pub const MIN_STEP: Duration = Duration::from_secs(5);
pub const MAX_PINGS: u32 = 20;
pub const POLITE_CONNECTIONS_PER_MINUTE: f64 = 6.0;
pub const DEFAULT_AGENT_SKEW: Duration = Duration::from_secs(300);
pub const DEFAULT_AGENT_MAX_BATCH_STEPS: usize = 1000;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Node {
    title: Option<String>,
    host: Option<String>,
    url: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    alerts: Vec<String>,
    #[serde(default)]
    depends: Vec<String>,
    #[serde(flatten)]
    settings: Settings,
}

struct Inherited {
    settings: Settings,
    tags: Vec<String>,
    alerts: Vec<String>,
    depends: Vec<String>,
}

fn add_unique(into: &mut Vec<String>, more: &[String]) {
    for item in more {
        if !into.contains(item) {
            into.push(item.clone());
        }
    }
}

fn decode_key(text: &str) -> Result<Vec<u8>, String> {
    let cleaned: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let raw = cleaned
        .strip_prefix("haze:")
        .map(str::to_string)
        .unwrap_or(cleaned);
    let bytes = sign::base64_decode(&raw)
        .map_err(|e| format!("{e}, expected base64"))?;
    if bytes.len() != ring::signature::ED25519_PUBLIC_KEY_LEN {
        return Err(format!(
            "{} bytes, an Ed25519 public key is {} bytes",
            bytes.len(),
            ring::signature::ED25519_PUBLIC_KEY_LEN
        ));
    }
    Ok(bytes)
}

impl Config {
    pub fn parse(text: &str) -> Result<Config, String> {
        let raw: RawConfig = toml::from_str(text).map_err(|e| e.to_string())?;
        let mut alerts = BTreeMap::new();
        for (name, rule) in &raw.alerts {
            let mut matcher: Matcher = rule
                .when
                .parse()
                .map_err(|e| format!("alert `{name}`: {e}"))?;
            if let Some(steps) = rule.baseline_steps {
                matcher = matcher.with_baseline_steps(steps);
            }
            let mut policy = AlertPolicy::default();
            if let Some(n) = rule.clear_after {
                policy.clear_after = n.max(1);
            }
            alerts.insert(
                name.clone(),
                Alert {
                    name: name.clone(),
                    matcher,
                    policy,
                    comment: rule.comment.clone(),
                },
            );
        }
        let root = Inherited {
            settings: raw.defaults.clone(),
            tags: Vec::new(),
            alerts: Vec::new(),
            depends: Vec::new(),
        };
        let mut targets = Vec::new();
        walk(&raw.targets, "", &root, &mut targets)?;
        check_politeness(&targets)?;
        for target in &targets {
            for alert in &target.alerts {
                if !alerts.contains_key(alert) {
                    return Err(format!(
                        "target `{}` uses unknown alert `{alert}`",
                        target.path
                    ));
                }
            }
            for dep in &target.depends {
                if !targets.iter().any(|t| &t.path == dep) {
                    return Err(format!(
                        "target `{}` depends on unknown target `{dep}`",
                        target.path
                    ));
                }
            }
        }
        let storage = raw.storage.unwrap_or(Storage {
            dir: "data".into(),
            retention_days: None,
            log_retention: None,
        });
        let log_retention = match storage.log_retention.as_deref() {
            None => DEFAULT_LOG_RETENTION,
            Some(text) => {
                let window =
                    parse_duration(text).map_err(|e| format!("[storage] log_retention: {e}"))?;
                if window.is_zero() {
                    return Err("[storage] log_retention must be longer than zero".into());
                }
                window
            }
        };
        for route in &raw.notify {
            if !matches!(route.kind.as_str(), "webhook" | "ntfy") {
                return Err(format!(
                    "notify kind `{}` is not webhook or ntfy",
                    route.kind
                ));
            }
            if !(route.url.starts_with("http://") || route.url.starts_with("https://")) {
                return Err(format!("notify url `{}` is not http or https", route.url));
            }
        }
        let show_addresses = raw
            .web
            .as_ref()
            .and_then(|w| w.show_addresses.as_deref())
            .map(ShowAddresses::parse)
            .transpose()?
            .unwrap_or_default();
        let mut agents = Vec::new();
        for agent in &raw.agents.list {
            let bytes = decode_key(&agent.public_key)
                .map_err(|e| format!("agent `{}` public_key: {e}", agent.name))?;
            if agents.iter().any(|a: &Agent| a.name == agent.name) {
                return Err(format!("agent `{}` is listed twice", agent.name));
            }
            let key: [u8; ring::signature::ED25519_PUBLIC_KEY_LEN] = bytes.try_into().unwrap();
            if agents.iter().any(|a: &Agent| a.public_key == key) {
                return Err(format!("agent `{}` repeats another agent's public key", agent.name));
            }
            agents.push(Agent {
                name: agent.name.clone(),
                public_key: key,
                tags: agent.tags.clone(),
            });
        }
        let agent_skew = match raw.agents.skew.as_deref() {
            None => DEFAULT_AGENT_SKEW,
            Some(text) => {
                let skew = parse_duration(text).map_err(|e| format!("[agents] skew: {e}"))?;
                if skew.is_zero() {
                    return Err("[agents] skew must be longer than zero".into());
                }
                skew
            }
        };
        Ok(Config {
            storage_dir: storage.dir,
            retention_days: storage.retention_days.unwrap_or(400),
            log_retention,
            listen: raw.web.and_then(|w| w.listen),
            show_addresses,
            agents,
            agent_skew,
            agent_max_batch_steps: raw.agents.max_batch_steps.unwrap_or(DEFAULT_AGENT_MAX_BATCH_STEPS),
            notify: raw.notify,
            alerts,
            targets,
        })
    }

    pub fn target(&self, path: &str) -> Option<&Target> {
        self.targets.iter().find(|t| t.path == path)
    }

    pub fn agent(&self, name: &str) -> Option<&Agent> {
        self.agents.iter().find(|a| a.name == name)
    }

    pub fn assigned_targets(&self, agent: &Agent) -> Vec<&Target> {
        self.targets
            .iter()
            .filter(|t| t.tags.iter().any(|tag| agent.tags.contains(tag)))
            .collect()
    }

    pub fn shown_address<R>(&self, target: &Target, resolve: R) -> Option<String>
    where
        R: FnOnce(&str) -> Option<Vec<std::net::IpAddr>>,
    {
        if target.hide_address {
            return None;
        }
        let address = target.address()?;
        match self.show_addresses {
            ShowAddresses::All => Some(address),
            ShowAddresses::None => None,
            ShowAddresses::Public => {
                let host = match &target.url {
                    Some(url) => crate::address::url_host(url),
                    None => target.host.as_deref().unwrap_or_default(),
                };
                (!crate::address::host_is_private(host, resolve)).then_some(address)
            }
        }
    }

    pub fn warnings(&self) -> Vec<String> {
        self.targets
            .iter()
            .filter(|t| t.probe == ProbeKind::Tcp)
            .filter_map(|t| {
                let instead = match t.port? {
                    22 => "icmp, or a longer step: sshd logs every bare connect and fail2ban counts them",
                    25 | 587 => "probe = \"smtp\", which reads the banner and says QUIT so the mail server logs a normal session",
                    _ => return None,
                };
                Some(format!(
                    "target `{}`: a bare tcp connect to port {} looks like a scan; use {instead}",
                    t.path,
                    t.port.unwrap_or_default(),
                ))
            })
            .collect()
    }
}

const NODE_KEYS: [&str; 20] = [
    "title",
    "host",
    "url",
    "tags",
    "alerts",
    "depends",
    "probe",
    "step",
    "pings",
    "timeout",
    "family",
    "source",
    "size",
    "tos",
    "port",
    "name",
    "record",
    "method",
    "allow_aggressive",
    "hide_address",
];

fn check_politeness(targets: &[Target]) -> Result<(), String> {
    let mut per_host: BTreeMap<String, f64> = BTreeMap::new();
    for t in targets.iter().filter(|t| t.probe.opens_connections()) {
        *per_host.entry(t.destination()).or_default() += t.per_minute();
    }
    for t in targets.iter().filter(|t| t.probe.opens_connections()) {
        let rate = per_host[&t.destination()];
        if !t.allow_aggressive && rate > POLITE_CONNECTIONS_PER_MINUTE + 1e-9 {
            return Err(format!(
                "target `{}`: {} would get {} connections a minute from haze, over the {} that \
                 rate limits and auto-bans tolerate; lower pings or raise step, or set \
                 allow_aggressive = true on the target",
                t.path,
                t.destination(),
                rate.round(),
                POLITE_CONNECTIONS_PER_MINUTE,
            ));
        }
    }
    Ok(())
}

fn walk(
    table: &toml::Table,
    prefix: &str,
    parent: &Inherited,
    out: &mut Vec<Target>,
) -> Result<(), String> {
    for (name, value) in table {
        let path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        let toml::Value::Table(child) = value else {
            return Err(format!("`{path}` is not a table of a target or group"));
        };
        let (own, nested): (toml::Table, toml::Table) = child
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .partition(|(k, v)| NODE_KEYS.contains(&k.as_str()) || !v.is_table());
        let node: Node = own
            .try_into()
            .map_err(|e: toml::de::Error| format!("`{path}`: {}", e.message()))?;
        let mut inherited = Inherited {
            settings: node.settings.layered_over(&parent.settings),
            tags: parent.tags.clone(),
            alerts: parent.alerts.clone(),
            depends: parent.depends.clone(),
        };
        add_unique(&mut inherited.tags, &node.tags);
        add_unique(&mut inherited.alerts, &node.alerts);
        add_unique(&mut inherited.depends, &node.depends);
        if node.host.is_some() || node.url.is_some() {
            if !nested.is_empty() {
                return Err(format!("target `{path}` cannot also hold targets"));
            }
            out.push(resolve(path, node, inherited)?);
        } else if nested.is_empty() {
            return Err(format!(
                "`{path}` has no host or url and no targets under it"
            ));
        } else {
            walk(&nested, &path, &inherited, out)?;
        }
    }
    Ok(())
}

fn resolve(path: String, node: Node, inherited: Inherited) -> Result<Target, String> {
    let s = inherited.settings;
    let probe = match (&s.probe, &node.url) {
        (Some(p), _) => ProbeKind::parse(p).map_err(|e| format!("target `{path}`: {e}"))?,
        (None, Some(_)) => ProbeKind::Http,
        (None, None) => ProbeKind::Icmp,
    };
    let duration =
        |field: &str, value: &Option<String>, default: Duration| -> Result<Duration, String> {
            value
                .as_deref()
                .map(parse_duration)
                .transpose()
                .map(|d| d.unwrap_or(default))
                .map_err(|e| format!("target `{path}` {field}: {e}"))
        };
    let step = duration("step", &s.step, Duration::from_secs(60))?;
    let timeout = duration("timeout", &s.timeout, Duration::from_secs(2))?;
    let pings = s.pings.unwrap_or(probe.default_pings());
    if step < MIN_STEP {
        return Err(format!(
            "target `{path}`: step must be at least {}s",
            MIN_STEP.as_secs()
        ));
    }
    if pings == 0 || pings > MAX_PINGS {
        return Err(format!("target `{path}`: pings must be 1 to {MAX_PINGS}"));
    }
    if timeout >= step {
        return Err(format!(
            "target `{path}`: timeout must be shorter than the step"
        ));
    }
    if let Some(f) = s.family
        && f != 4
        && f != 6
    {
        return Err(format!("target `{path}`: family is 4 or 6, not {f}"));
    }
    let needs_url = probe == ProbeKind::Http;
    if needs_url && node.url.is_none() {
        return Err(format!(
            "target `{path}`: the {} probe needs a url",
            probe.name()
        ));
    }
    if !needs_url && node.host.is_none() {
        return Err(format!(
            "target `{path}`: the {} probe needs a host",
            probe.name()
        ));
    }
    if probe == ProbeKind::Dns && s.name.is_none() {
        return Err(format!(
            "target `{path}`: the dns probe needs a name to look up"
        ));
    }
    if let Some(record) = &s.record
        && !matches!(
            record.to_ascii_uppercase().as_str(),
            "A" | "AAAA" | "NS" | "MX" | "TXT" | "SOA" | "CNAME"
        )
    {
        return Err(format!(
            "target `{path}`: record `{record}` is not A, AAAA, NS, MX, TXT, SOA or CNAME"
        ));
    }
    if let Some(method) = &s.method
        && !matches!(method.to_ascii_uppercase().as_str(), "HEAD" | "GET")
    {
        return Err(format!(
            "target `{path}`: method `{method}` is not HEAD or GET"
        ));
    }
    if matches!(probe, ProbeKind::Tcp | ProbeKind::Udp) && s.port.is_none() {
        return Err(format!(
            "target `{path}`: the {} probe needs a port",
            probe.name()
        ));
    }
    Ok(Target {
        path,
        title: node.title,
        host: node.host,
        url: node.url,
        probe,
        step,
        pings,
        timeout,
        family: s.family,
        source: s.source,
        size: s.size.unwrap_or(56),
        tos: s.tos,
        port: s.port,
        name: s.name,
        record: s.record.map(|r| r.to_ascii_uppercase()),
        method: s.method.map(|m| m.to_ascii_uppercase()),
        allow_aggressive: s.allow_aggressive.unwrap_or(false),
        hide_address: s.hide_address.unwrap_or(false),
        tags: inherited.tags,
        alerts: inherited.alerts,
        depends: inherited.depends,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = r#"
[defaults]
step = "60s"
timeout = "2s"

[storage]
dir = "/var/lib/haze"

[alerts.loss]
when = "loss >= 10% for 3 steps"
clear_after = 2

[alerts.slow]
when = "median > 2x baseline 3 of 5"
baseline_steps = 60

[targets.dns]
tags = ["dns"]
alerts = ["loss"]
step = "30s"

[targets.dns.cloudflare]
host = "1.1.1.1"
tags = ["anycast"]

[targets.dns.google]
host = "8.8.8.8"
pings = 10
alerts = ["slow"]
depends = ["edge/router"]

[targets.dns.v6.cloudflare]
host = "2606:4700:4700::1111"
family = 6

[targets.edge.router]
host = "192.0.2.1"

[targets.web.example]
url = "https://example.com/"
timeout = "5s"

[targets.web.ssh]
host = "example.com"
probe = "tcp"
port = 22
"#;

    #[test]
    fn agents_are_parsed_strictly_with_their_tags() {
        use ring::signature::KeyPair;
        let key = |seed: u8| {
            let pair = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap();
            base64(pair.public_key().as_ref())
        };
        let text = format!(
            "[agents]\nmax_batch_steps = 5\n[[agents.list]]\nname = \"edge\"\npublic_key = \"{}\"\ntags = [\"dns\"]\n[targets.dns]\ntags = [\"dns\"]\n[targets.dns.one]\nhost = \"192.0.2.1\"\n[targets.web]\nurl = \"https://example.com/\"\ntags = [\"web\"]",
            key(1)
        );
        let config = Config::parse(&text).unwrap();
        let edge = config.agent("edge").unwrap();
        assert_eq!(edge.tags, ["dns"]);
        assert_eq!(config.agent_max_batch_steps, 5);
        assert_eq!(config.agent_skew, DEFAULT_AGENT_SKEW);
        let skewed = Config::parse("[agents]\nskew = \"90s\"\n[targets.a]\nhost = \"192.0.2.1\"").unwrap();
        assert_eq!(skewed.agent_skew, Duration::from_secs(90));
        assert_eq!(
            config
                .assigned_targets(edge)
                .iter()
                .map(|t| t.path.as_str())
                .collect::<Vec<_>>(),
            ["dns/one"]
        );
        assert_eq!(edge.fingerprint().len(), 16);
        assert!(edge.fingerprint().chars().all(|c| c.is_ascii_hexdigit()));

        assert!(
            error_of(&format!("[agents]\nmax_batch_steps = 0\nwobble = 1")).contains("wobble")
        );
        assert!(
            error_of(&format!(
                "[[agents.list]]\nname = \"a\"\npublic_key = \"{}\"\nwobble = 1",
                key(2)
            ))
            .contains("wobble")
        );
        assert!(
            error_of("[[agents.list]]\nname = \"a\"").contains("public_key"),
            "a missing key is an error"
        );
        assert!(
            error_of("[[agents.list]]\nname = \"a\"\npublic_key = \"not base64!\"").contains("base64")
        );
        assert!(error_of("[[agents.list]]\nname = \"a\"\npublic_key = \"AAAA\"").contains("bytes"));
        let twice = format!(
            "[[agents.list]]\nname = \"a\"\npublic_key = \"{}\"\n[[agents.list]]\nname = \"a\"\npublic_key = \"{}\"",
            key(3),
            key(3)
        );
        assert!(error_of(&twice).contains("listed twice"));
        let shared = format!(
            "[[agents.list]]\nname = \"a\"\npublic_key = \"{}\"\n[[agents.list]]\nname = \"b\"\npublic_key = \"{}\"",
            key(4),
            key(4)
        );
        assert!(error_of(&shared).contains("repeats another agent's public key"));
    }

    fn base64(bytes: &[u8]) -> String {
        sign::base64_encode(bytes)
    }

    #[test]
    fn targets_inherit_from_their_groups() {
        let config = Config::parse(EXAMPLE).unwrap();
        let paths: Vec<&str> = config.targets.iter().map(|t| t.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "dns/cloudflare",
                "dns/google",
                "dns/v6/cloudflare",
                "edge/router",
                "web/example",
                "web/ssh"
            ]
        );
        let cf = config.target("dns/cloudflare").unwrap();
        assert_eq!(cf.step, Duration::from_secs(30));
        assert_eq!(cf.pings, 20);
        assert_eq!(cf.timeout, Duration::from_secs(2));
        assert_eq!(cf.tags, ["dns", "anycast"]);
        assert_eq!(cf.alerts, ["loss"]);
        assert_eq!(cf.probe, ProbeKind::Icmp);

        let google = config.target("dns/google").unwrap();
        assert_eq!(google.pings, 10);
        assert_eq!(google.alerts, ["loss", "slow"]);
        assert_eq!(google.depends, ["edge/router"]);

        let v6 = config.target("dns/v6/cloudflare").unwrap();
        assert_eq!(v6.family, Some(6));
        assert_eq!(v6.step, Duration::from_secs(30));
        assert_eq!(v6.tags, ["dns"]);

        let router = config.target("edge/router").unwrap();
        assert_eq!(router.step, Duration::from_secs(60));
        assert!(router.alerts.is_empty());

        let web = config.target("web/example").unwrap();
        assert_eq!(web.probe, ProbeKind::Http);
        assert_eq!(web.timeout, Duration::from_secs(5));
        assert_eq!(config.target("web/ssh").unwrap().port, Some(22));

        assert_eq!(config.storage_dir, "/var/lib/haze");
        assert_eq!(config.retention_days, 400);
        assert_eq!(config.log_retention, DEFAULT_LOG_RETENTION);
        assert_eq!(config.alerts["loss"].policy.clear_after, 2);
        assert!(matches!(
            config.alerts["slow"].matcher,
            Matcher::Threshold {
                baseline_steps: 60,
                ..
            }
        ));
    }

    fn error_of(text: &str) -> String {
        Config::parse(text).expect_err("should not parse")
    }

    #[test]
    fn shown_addresses_follow_web_show_addresses_and_hide_address() {
        let text = |show: &str| {
            format!(
                r#"
{show}
[targets.mgmt]
hide_address = false
[targets.mgmt.pve]
host = "10.97.0.5"
[targets.mgmt.k8s]
url = "https://10.97.0.31:6443/"
[targets.mgmt.v6]
host = "fd97::5"
probe = "tcp"
port = 22
allow_aggressive = true
[targets.public]
[targets.public.one]
host = "1.1.1.1"
[targets.public.site]
url = "https://example.com/"
[targets.secret]
hide_address = true
[targets.secret.box]
host = "8.8.8.8"
[targets.secret.shown]
host = "9.9.9.9"
hide_address = false
"#
            )
        };
        let resolve = |host: &str| match host {
            "example.com" => Some(vec!["93.184.215.14".parse().unwrap()]),
            _ => None,
        };
        let shown = |config: &Config| -> Vec<Option<String>> {
            config
                .targets
                .iter()
                .map(|t| config.shown_address(t, resolve))
                .collect()
        };
        let s = |v: &str| Some(v.to_string());

        let all = Config::parse(&text("")).unwrap();
        assert_eq!(all.show_addresses, ShowAddresses::All);
        assert_eq!(
            shown(&all),
            [
                s("10.97.0.5"),
                s("https://10.97.0.31:6443/"),
                s("[fd97::5]:22"),
                s("1.1.1.1"),
                s("https://example.com/"),
                None,
                s("9.9.9.9"),
            ]
        );

        let public = Config::parse(&text("[web]\nshow_addresses = \"public\"")).unwrap();
        assert_eq!(
            shown(&public),
            [
                None,
                None,
                None,
                s("1.1.1.1"),
                s("https://example.com/"),
                None,
                s("9.9.9.9"),
            ]
        );

        let none = Config::parse(&text("[web]\nshow_addresses = \"none\"")).unwrap();
        assert!(shown(&none).iter().all(Option::is_none));

        assert!(
            error_of("[web]\nshow_addresses = \"some\"\n[targets.a]\nhost = \"1.1.1.1\"")
                .contains("show_addresses")
        );
    }

    #[test]
    fn dns_settings_are_inherited_from_groups() {
        let config = Config::parse(
            "[targets.dns]\nprobe = \"dns\"\nname = \"example.com\"\nrecord = \"aaaa\"\n[targets.dns.cloudflare]\nhost = \"1.1.1.1\"\n[targets.dns.google]\nhost = \"8.8.8.8\"\nname = \"example.org\"",
        )
        .unwrap();
        let cf = config.target("dns/cloudflare").unwrap();
        assert_eq!(cf.probe, ProbeKind::Dns);
        assert_eq!(cf.name.as_deref(), Some("example.com"));
        assert_eq!(cf.record.as_deref(), Some("AAAA"));
        let google = config.target("dns/google").unwrap();
        assert_eq!(google.name.as_deref(), Some("example.org"));
        assert_eq!(google.record.as_deref(), Some("AAAA"));
    }

    #[test]
    fn web_notify_and_dns_settings() {
        let config = Config::parse(
            r#"
[web]
listen = "127.0.0.1:8480"

[[notify]]
kind = "ntfy"
url = "https://ntfy.sh/haze-alerts"
tags = ["dns"]

[[notify]]
kind = "webhook"
url = "http://127.0.0.1:9000/hook"

[targets.lookup]
probe = "dns"
host = "1.1.1.1"
name = "example.com"
record = "aaaa"
"#,
        )
        .unwrap();
        assert_eq!(config.listen.as_deref(), Some("127.0.0.1:8480"));
        assert_eq!(config.notify.len(), 2);
        assert_eq!(config.notify[0].tags, ["dns"]);
        let lookup = config.target("lookup").unwrap();
        assert_eq!(lookup.probe, ProbeKind::Dns);
        assert_eq!(lookup.record.as_deref(), Some("AAAA"));
        assert!(
            error_of("[targets.a]\nprobe = \"dns\"\nhost = \"1.1.1.1\"").contains("needs a name")
        );
        let error = error_of("[targets.relay]\nprobe = \"websocket\"\nurl = \"https://x\"");
        assert!(error.contains("`relay`") && error.contains("`websocket` is not a probe"));
        assert!(
            error_of("[targets.a]\nprobe = \"dns\"\nhost = \"x\"\nname = \"y\"\nrecord = \"PTRX\"")
                .contains("record")
        );
        assert!(
            error_of("[[notify]]\nkind = \"pager\"\nurl = \"http://x\"")
                .contains("webhook or ntfy")
        );
        assert!(
            error_of("[[notify]]\nkind = \"ntfy\"\nurl = \"ftp://x\"").contains("http or https")
        );
    }

    #[test]
    fn pings_default_per_probe_kind() {
        let config = Config::parse(
            r#"
[targets.icmp]
host = "1.1.1.1"
[targets.udp]
host = "127.0.0.1"
probe = "udp"
port = 7
[targets.dns]
host = "1.1.1.1"
probe = "dns"
name = "example.com"
[targets.tcp]
host = "example.com"
probe = "tcp"
port = 443
[targets.http]
url = "https://example.com/"
[targets.set]
url = "https://example.org/"
pings = 3
step = "30s"
"#,
        )
        .unwrap();
        let pings = |p: &str| {
            let t = config.target(p).unwrap();
            (t.pings, t.step.as_secs())
        };
        assert_eq!(pings("icmp"), (20, 60));
        assert_eq!(pings("udp"), (20, 60));
        assert_eq!(pings("dns"), (5, 60));
        assert_eq!(pings("tcp"), (3, 60));
        assert_eq!(pings("http"), (1, 60));
        assert_eq!(pings("set"), (3, 30));
    }

    #[test]
    fn aggressive_connection_rates_need_allow_aggressive() {
        let error = error_of("[targets.a]\nurl = \"https://example.com/\"\npings = 20");
        assert!(error.contains("`a`"), "{error}");
        assert!(error.contains("allow_aggressive"), "{error}");
        assert!(
            error_of(
                "[targets.a]\nhost = \"x\"\nprobe = \"tcp\"\nport = 443\npings = 2\nstep = \"15s\""
            )
            .contains("8 connections a minute")
        );
        Config::parse("[defaults]\npings = 20\n[targets.a]\nhost = \"1.1.1.1\"\nprobe = \"dns\"\nname = \"x\"").unwrap();
        Config::parse("[targets.a]\nurl = \"https://example.com/\"\npings = 6").unwrap();
        Config::parse("[defaults]\npings = 20\n[targets.a]\nhost = \"1.1.1.1\"").unwrap();
        let allowed = Config::parse(
            "[targets.a]\nurl = \"https://example.com/\"\npings = 20\nallow_aggressive = true",
        )
        .unwrap();
        assert_eq!(allowed.targets[0].pings, 20);
        assert!(allowed.targets[0].allow_aggressive);
    }

    #[test]
    fn plain_tcp_to_mail_or_ssh_ports_is_warned_about() {
        let config = Config::parse(
            "[targets.ssh]\nhost = \"x\"\nprobe = \"tcp\"\nport = 22\n[targets.mx]\nhost = \"x\"\nprobe = \"tcp\"\nport = 25\n[targets.sub]\nhost = \"y\"\nprobe = \"tcp\"\nport = 587\n[targets.web]\nhost = \"x\"\nprobe = \"tcp\"\nport = 443\n[targets.smtp]\nhost = \"z\"\nprobe = \"smtp\"",
        )
        .unwrap();
        let warnings = config.warnings();
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        assert!(
            warnings[0].contains("`ssh`") && warnings[0].contains("icmp"),
            "{warnings:?}"
        );
        assert!(
            warnings[1].contains("`mx`") && warnings[1].contains("smtp"),
            "{warnings:?}"
        );
        assert!(
            warnings[2].contains("`sub`") && warnings[2].contains("smtp"),
            "{warnings:?}"
        );
    }

    #[test]
    fn rejects_mistakes_with_the_target_named() {
        assert!(
            error_of("[targets.a]\nhost = \"x\"\nalerts = [\"nope\"]")
                .contains("unknown alert `nope`")
        );
        assert!(error_of("[targets.a]\nhost = \"x\"\nstep = \"1s\"").contains("at least 5s"));
        assert!(error_of("[targets.a]\nhost = \"x\"\npings = 50").contains("1 to 20"));
        assert!(error_of("[targets.a]\nhost = \"x\"\nprobe = \"tcp\"").contains("needs a port"));
        assert!(
            error_of("[targets.a]\nurl = \"https://x/\"\nmethod = \"POST\"")
                .contains("not HEAD or GET")
        );
        assert!(
            error_of("[targets.a]\nhost = \"x\"\ndepends = [\"b\"]").contains("unknown target `b`")
        );
        assert!(error_of("[targets.a]\nhost = \"x\"\nwobble = 1").contains("wobble"));
        assert!(error_of("[targets.a]\ntags = [\"x\"]").contains("no host or url"));
        assert!(error_of("[alerts.x]\nwhen = \"median 20\"").contains("alert `x`"));
        assert!(
            error_of("[targets.a]\nhost = \"x\"\n[targets.a.b]\nhost = \"y\"")
                .contains("cannot also hold")
        );
    }

    #[test]
    fn log_retention_is_a_storage_duration() {
        let config = Config::parse("[storage]\ndir = \"d\"\nlog_retention = \"30d\"").unwrap();
        assert_eq!(config.log_retention, Duration::from_secs(30 * 86_400));
        assert!(
            error_of("[storage]\ndir = \"d\"\nlog_retention = \"2 weeks\"")
                .contains("log_retention")
        );
        assert!(
            error_of("[storage]\ndir = \"d\"\nlog_retention = \"0s\"").contains("longer than zero")
        );
        assert!(error_of("[storage]\ndir = \"d\"\nlog_keep = \"1d\"").contains("log_keep"));
    }
}
