mod agent;
mod logging;
mod notify;
mod run;

use std::net::SocketAddr;

const DEFAULT_LISTEN: &str = "127.0.0.1:8480";

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use haze_core::config::MIN_STEP;
use haze_core::duration::{format_ms, parse_duration};
use haze_core::{Config, ProbeKind, Target, smoke_line};
use haze_probe::{Sampler, build};

#[derive(Parser)]
#[command(
    name = "haze",
    version,
    about = "Latency and loss monitoring with smoke graphs"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
    #[arg(
        short,
        long,
        env = "HAZE_LOG",
        global = true,
        default_value = "info",
        help = "Log level for the log file: off, error, warn, info, debug or trace"
    )]
    log_level: String,
    #[arg(
        long,
        env = "HAZE_LOG_CONSOLE",
        global = true,
        default_value = "info",
        help = "Log level on the console: off, error, warn, info, debug or trace"
    )]
    log_console: String,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Ping a host once and print its smoke line")]
    Ping {
        host: String,
        #[arg(short = 'c', long, default_value_t = 20)]
        count: u32,
        #[arg(short = 'i', long, default_value = "1s", value_parser = parse_duration)]
        interval: Duration,
        #[arg(short = 'W', long, default_value = "2s", value_parser = parse_duration)]
        timeout: Duration,
        #[arg(long, value_parser = ["icmp", "tcp", "udp", "http", "dns", "smtp"], default_value = "icmp")]
        probe: String,
        #[arg(long, help = "Name to look up with the dns probe")]
        name: Option<String>,
        #[arg(long, help = "Record type for the dns probe", default_value = "A")]
        record: String,
        #[arg(short = 'p', long)]
        port: Option<u16>,
        #[arg(short = '4', conflicts_with = "ipv6")]
        ipv4: bool,
        #[arg(short = '6')]
        ipv6: bool,
        #[arg(short = 's', long, default_value_t = 56)]
        size: usize,
        #[arg(short = 'I', long)]
        source: Option<String>,
        #[arg(short = 'Q', long)]
        tos: Option<u8>,
    },
    #[command(about = "Parse a config file strictly and print the settings in use")]
    Check {
        #[arg(env = "HAZE_CONFIG", default_value = "haze.toml")]
        config: PathBuf,
        #[arg(long, help = "Print machine readable json")]
        json: bool,
    },
    #[command(about = "Probe every target in a config, store the steps and evaluate alerts")]
    Run {
        #[arg(env = "HAZE_CONFIG", default_value = "haze.toml")]
        config: PathBuf,
        #[arg(long, env = "HAZE_DATA")]
        data: Option<PathBuf>,
        #[arg(long = "for", value_parser = parse_duration)]
        duration: Option<Duration>,
        #[arg(short, long)]
        quiet: bool,
        #[arg(long, env = "HAZE_LISTEN", conflicts_with = "no_web")]
        listen: Option<SocketAddr>,
        #[arg(long)]
        no_web: bool,
    },
    #[command(about = "Summarise stored steps per target")]
    Show {
        #[arg(env = "HAZE_DATA", default_value = "data")]
        dir: PathBuf,
        #[arg(long, default_value = "1h", value_parser = parse_duration)]
        last: Duration,
        target: Option<String>,
    },
    #[command(about = "Log file commands: path, tail, export and level")]
    Log {
        #[command(subcommand)]
        action: LogCommand,
    },
    #[command(about = "Remote vantage point: keygen and run")]
    Agent {
        #[command(subcommand)]
        action: AgentCommand,
    },
}

#[derive(Subcommand)]
enum AgentCommand {
    #[command(about = "Make a signing key and print its public half for the server allowlist")]
    Keygen {
        #[arg(long, env = "HAZE_AGENT_KEY", default_value = "agent.key")]
        out: PathBuf,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        json: bool,
    },
    #[command(about = "Fetch the assignment, probe, store locally and push steps to the server")]
    Run {
        #[arg(long, env = "HAZE_AGENT_SERVER")]
        server: String,
        #[arg(long, env = "HAZE_AGENT_NAME")]
        name: String,
        #[arg(long, env = "HAZE_AGENT_KEY", default_value = "agent.key")]
        key: PathBuf,
        #[arg(long, env = "HAZE_AGENT_DATA", default_value = "agent-data")]
        data: PathBuf,
        #[arg(long = "for", value_parser = parse_duration)]
        duration: Option<Duration>,
        #[arg(long, default_value = "30s", value_parser = parse_duration)]
        push_every: Duration,
        #[arg(long, default_value_t = 500)]
        batch: usize,
    },
}

#[derive(Subcommand)]
enum LogCommand {
    #[command(about = "Print the log file path")]
    Path {
        #[arg(env = "HAZE_DATA", default_value = "data")]
        dir: PathBuf,
    },
    #[command(about = "Print the last lines of the log file")]
    Tail {
        #[arg(env = "HAZE_DATA", default_value = "data")]
        dir: PathBuf,
        #[arg(short = 'n', long, default_value_t = 20)]
        lines: usize,
    },
    #[command(about = "Copy the log file to stdout")]
    Export {
        #[arg(env = "HAZE_DATA", default_value = "data")]
        dir: PathBuf,
    },
    #[command(about = "Show the log level a run would use")]
    Level {
        #[arg(env = "HAZE_DATA", default_value = "data")]
        dir: PathBuf,
        value: Option<String>,
        #[arg(long, help = "Write the new level to the log dir setting file")]
        write: bool,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    logging::set_panic_hook();
    let filter = logging::parse_level(&cli.log_level)
        .map_err(anyhow::Error::msg)
        .with_context(|| format!("--log-level {}", cli.log_level))?;
    let console = logging::parse_level(&cli.log_console)
        .map_err(anyhow::Error::msg)
        .with_context(|| format!("--log-console {}", cli.log_console))?;
    let runtime = tokio::runtime::Runtime::new()?;
    match cli.command {
        Command::Ping {
            host,
            count,
            interval,
            timeout,
            probe,
            name,
            record,
            port,
            ipv4,
            ipv6,
            size,
            source,
            tos,
        } => {
            if count == 0 || count > haze_core::config::MAX_PINGS {
                bail!("count must be 1 to {}", haze_core::config::MAX_PINGS);
            }
            let kind = ProbeKind::parse(&probe).map_err(anyhow::Error::msg)?;
            let by_url = matches!(kind, ProbeKind::Http);
            if kind == ProbeKind::Dns && name.is_none() {
                bail!("the dns probe needs --name");
            }
            let target = Target {
                path: host.clone(),
                title: None,
                host: (!by_url).then(|| host.clone()),
                url: by_url.then(|| host.clone()),
                name,
                record: Some(record.to_ascii_uppercase()),
                method: None,
                allow_aggressive: true,
                hide_address: false,
                probe: kind,
                step: (interval * count).max(MIN_STEP),
                pings: count,
                timeout,
                family: if ipv4 {
                    Some(4)
                } else if ipv6 {
                    Some(6)
                } else {
                    None
                },
                source,
                size,
                tos,
                port,
                tags: Vec::new(),
                alerts: Vec::new(),
                depends: Vec::new(),
            };
            if matches!(kind, ProbeKind::Tcp | ProbeKind::Udp) && port.is_none() {
                bail!("the {probe} probe needs --port");
            }
            runtime.block_on(ping(target, interval * count))
        }
        Command::Check { config, json } => {
            let config = load(&config)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&config_json(&config))?);
            } else {
                print!("{}", describe(&config));
            }
            Ok(())
        }
        Command::Run {
            config,
            data,
            duration,
            quiet,
            listen,
            no_web,
        } => {
            let mut config = load(&config)?;
            for route in &config.notify {
                if let Some(token) = &route.token {
                    logging::add_secret(token);
                }
            }
            let data_dir = data
                .clone()
                .unwrap_or_else(|| PathBuf::from(&config.storage_dir));
            logging::set_console_level(console);
            logging::init(&data_dir, filter, config.log_retention);
            for warning in config.warnings() {
                log::warn!("{warning}");
            }
            if let Some(data) = data {
                config.storage_dir = data.display().to_string();
            }
            startup_block(&config, &data_dir);
            let listen = match (no_web, listen, &config.listen) {
                (true, _, _) => None,
                (false, Some(listen), _) => Some(listen),
                (false, None, Some(text)) => Some(
                    text.parse()
                        .with_context(|| format!("[web] listen `{text}` is not an address:port"))?,
                ),
                (false, None, None) => Some(DEFAULT_LISTEN.parse()?),
            };
            let options = run::Options {
                duration,
                quiet,
                listen,
                notify: config.notify.clone(),
            };
            runtime.block_on(run::run(config, options))
        }
        Command::Show { dir, last, target } => show(&dir, last, target.as_deref()),
        Command::Log { action } => log_command(action),
        Command::Agent { action } => match action {
            AgentCommand::Keygen { out, force, json } => {
                let made = agent::keygen(&out, force)?;
                if json {
                    println!(
                        "{}",
                        serde_json::json!({"key_file": out, "public_key": made.public_key, "fingerprint": made.fingerprint})
                    );
                } else {
                    println!("wrote {}", out.display());
                    println!("fingerprint {}", made.fingerprint);
                    println!("add to the server config:\n[[agents.list]]\nname = \"NAME\"\npublic_key = \"{}\"\ntags = [\"TAG\"]", made.public_key);
                }
                Ok(())
            }
            AgentCommand::Run { server, name, key, data, duration, push_every, batch } => {
                logging::set_console_level(console);
                logging::init(&data, filter, Duration::from_secs(7 * 86_400));
                runtime.block_on(agent::run(agent::Options {
                    server, name, key, data, duration, push_every, batch,
                }))
            }
        },
    }
}

fn startup_block(config: &Config, data_dir: &std::path::Path) {
    log::info!(
        "haze {} starting, {} targets, {} alerts, {} notify routes, data in {} for {} days",
        env!("CARGO_PKG_VERSION"),
        config.targets.len(),
        config.alerts.len(),
        config.notify.len(),
        data_dir.display(),
        config.retention_days,
    );
    let rotation = logging::Rotation::plan(data_dir, config.log_retention);
    log::info!(
        "log in {} kept {}s: {} rotated files of {} bytes plus the current one",
        logging::log_path(data_dir).display(),
        rotation.window.as_secs(),
        rotation.rotated_files,
        rotation.file_bytes,
    );
    for target in &config.targets {
        let what = target
            .url
            .as_deref()
            .or(target.host.as_deref())
            .unwrap_or_default();
        let port = target.port.map(|p| format!(":{p}")).unwrap_or_default();
        log::info!(
            "target {} probe {} {}{} every {}s x{} timeout {}ms",
            target.path,
            target.probe.name(),
            what,
            port,
            target.step.as_secs(),
            target.pings,
            target.timeout.as_millis(),
        );
    }
}

fn log_command(action: LogCommand) -> Result<()> {
    match action {
        LogCommand::Path { dir } => {
            println!("{}", logging::log_path(&dir).display());
            Ok(())
        }
        LogCommand::Tail { dir, lines } => {
            let path = logging::log_path(&dir);
            let text = std::fs::read_to_string(&path).with_context(|| {
                format!("reading {} (is haze run writing there?)", path.display())
            })?;
            let take = text.lines().rev().take(lines).collect::<Vec<_>>();
            for line in take.iter().rev() {
                println!("{line}");
            }
            Ok(())
        }
        LogCommand::Export { dir } => {
            let path = logging::log_path(&dir);
            print!(
                "{}",
                std::fs::read_to_string(&path)
                    .with_context(|| format!("reading {}", path.display()))?
            );
            Ok(())
        }
        LogCommand::Level { dir, value, write } => {
            let path = logging::log_path(&dir);
            let current = match std::fs::read_to_string(&path) {
                Ok(text) => last_level(&text).unwrap_or_else(|| "info".into()),
                Err(_) => "info".into(),
            };
            match value {
                None => {
                    println!(
                        "level {current} in {}; set it with --log-level or HAZE_LOG",
                        path.display()
                    );
                    Ok(())
                }
                Some(text) => {
                    let filter = logging::parse_level(&text)
                        .map_err(anyhow::Error::msg)
                        .with_context(|| format!("--log-level {text}"))?;
                    println!("level {} -> {}", current, filter.as_str());
                    if write {
                        bail!(
                            "the level is read at start; restart haze with --log-level {} to change it",
                            filter.as_str()
                        );
                    }
                    Ok(())
                }
            }
        }
    }
}

fn last_level(text: &str) -> Option<String> {
    text.lines()
        .filter_map(|line| line.split_whitespace().nth(1).map(str::to_string))
        .find(|level| logging::parse_level(level).is_ok())
}

pub fn load(path: &PathBuf) -> Result<Config> {
    let text = std::fs::read_to_string(path).with_context(|| {
        format!(
            "reading {} (pass a config path or set HAZE_CONFIG)",
            path.display()
        )
    })?;
    Config::parse(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))
}

fn log_json(config: &Config) -> serde_json::Value {
    let rotation = logging::Rotation::plan(
        std::path::Path::new(&config.storage_dir),
        config.log_retention,
    );
    serde_json::json!({
        "retention_secs": rotation.window.as_secs(),
        "file_span_secs": rotation.file_span.as_secs(),
        "file_bytes": rotation.file_bytes,
        "rotated_files": rotation.rotated_files,
        "kept_files": rotation.kept_files,
    })
}

fn config_json(config: &Config) -> serde_json::Value {
    serde_json::json!({
        "storage_dir": config.storage_dir,
        "retention_days": config.retention_days,
        "log": log_json(config),
        "listen": config.listen,
        "show_addresses": format!("{:?}", config.show_addresses).to_lowercase(),
        "notify": config.notify.iter().map(|r| serde_json::json!({
            "kind": r.kind,
            "url": r.url,
            "tags": r.tags,
            "token": r.token.as_ref().map(|_| "[redacted]"),
        })).collect::<Vec<_>>(),
        "alerts": config.alerts.keys().collect::<Vec<_>>(),
        "agents": config.agents.iter().map(|a| serde_json::json!({
            "name": a.name,
            "key": a.fingerprint(),
            "tags": a.tags,
        })).collect::<Vec<_>>(),
        "targets": config.targets.iter().map(|t| serde_json::json!({
            "path": t.path,
            "title": t.title,
            "host": t.host,
            "url": t.url,
            "probe": t.probe.name(),
            "step_secs": t.step.as_secs(),
            "pings": t.pings,
            "timeout_ms": t.timeout.as_millis(),
            "family": t.family,
            "port": t.port,
            "name": t.name,
            "record": t.record,
            "method": t.method,
            "tags": t.tags,
            "alerts": t.alerts,
            "depends": t.depends,
            "hide_address": t.hide_address,
            "allow_aggressive": t.allow_aggressive,
        })).collect::<Vec<_>>(),
        "warnings": config.warnings(),
    })
}

pub fn describe(config: &Config) -> String {
    let mut out = format!(
        "{} targets, {} alerts, data in {} for {} days\n",
        config.targets.len(),
        config.alerts.len(),
        config.storage_dir,
        config.retention_days,
    );
    let rotation = logging::Rotation::plan(
        std::path::Path::new(&config.storage_dir),
        config.log_retention,
    );
    out.push_str(&format!(
        "log kept {}s: {} files of {} bytes, each {}s, plus the current one, {} in all\n",
        rotation.window.as_secs(),
        rotation.rotated_files,
        rotation.file_bytes,
        rotation.file_span.as_secs(),
        rotation.kept_files,
    ));
    for t in &config.targets {
        let what = t.url.as_deref().or(t.host.as_deref()).unwrap_or_default();
        let port = t.port.map(|p| format!(":{p}")).unwrap_or_default();
        out.push_str(&format!(
            "  {:<28} {:<5} {}{} every {}s x{} timeout {}ms",
            t.path,
            t.probe.name().to_string(),
            what,
            port,
            t.step.as_secs(),
            t.pings,
            t.timeout.as_millis(),
        ));
        if !t.tags.is_empty() {
            out.push_str(&format!(" tags {}", t.tags.join(",")));
        }
        if !t.alerts.is_empty() {
            out.push_str(&format!(" alerts {}", t.alerts.join(",")));
        }
        out.push('\n');
    }
    for agent in &config.agents {
        out.push_str(&format!(
            "  agent {:<22} key {} tags {}\n",
            agent.name,
            agent.fingerprint(),
            agent.tags.join(","),
        ));
    }
    for warning in config.warnings() {
        out.push_str(&format!("warning: {warning}\n"));
    }
    out
}

pub fn scale_for(max: Option<Duration>) -> Duration {
    let ms = max.map(|m| m.as_secs_f64() * 1e3).unwrap_or(1.0).max(0.1) * 1.1;
    let magnitude = 10f64.powf(ms.log10().floor());
    let nice = [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .map(|f| f * magnitude)
        .find(|v| *v >= ms)
        .unwrap_or(10.0 * magnitude);
    Duration::from_secs_f64(nice / 1e3)
}

async fn ping(target: Target, span: Duration) -> Result<()> {
    let probe = build(&target).await.map_err(anyhow::Error::msg)?;
    let sampler = Sampler::new(Arc::clone(&probe));
    let (step, detail) = sampler.step(target.pings, span, target.timeout).await;
    let summary = step.summary();
    let scale = scale_for(summary.max);
    println!(
        "{} {} pings over {:.1}s, scale 0-{} ms",
        target.path,
        target.pings,
        span.as_secs_f64(),
        format_ms(scale)
    );
    println!("{}", smoke_line(&step, scale));
    if let Some(reply) = &detail.last_reply {
        let phases: Vec<String> = reply
            .phases
            .iter()
            .map(|(n, d)| format!("{n} {}", format_ms(*d)))
            .collect();
        if !phases.is_empty() {
            println!("last: {} ms", phases.join(", "));
        }
        if let Some(note) = &reply.note {
            println!("last: {note}");
        }
    }
    if step.duplicates > 0 || step.reordered > 0 {
        println!(
            "{} duplicates, {} out of order",
            step.duplicates, step.reordered
        );
    }
    for (seq, error) in detail.errors.iter().take(3) {
        println!("seq {seq}: {error}");
    }
    if summary.received == 0 {
        bail!("no replies from {}", target.path);
    }
    Ok(())
}

fn show(dir: &PathBuf, last: Duration, only: Option<&str>) -> Result<()> {
    let store = haze_store::Store::open(dir)?;
    let now = run::now_ms();
    let from = now - last.as_millis() as i64;
    for target in store.targets()? {
        if only.is_some_and(|o| o != target) {
            continue;
        }
        let buckets = store.query(&target, from, now + 1, now + 1 - from)?;
        let Some(b) = buckets.first() else {
            continue;
        };
        let h = &b.histogram;
        let ms = |d: Option<Duration>| d.map(format_ms).unwrap_or_else(|| "-".into());
        println!(
            "{target:<28} {:>4} steps {:>6} pings loss {:>5.1}%{} min {} p10 {} med {} p90 {} max {} ms",
            b.steps,
            b.sent,
            b.loss() * 100.0,
            if b.refused > 0 {
                format!(" refused {}", b.refused)
            } else {
                String::new()
            },
            ms(h.min()),
            ms(h.quantile(0.1)),
            ms(h.quantile(0.5)),
            ms(h.quantile(0.9)),
            ms(h.max()),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_prints_warnings_after_the_targets() {
        let config =
            Config::parse("[targets.ssh]\nhost = \"example.com\"\nprobe = \"tcp\"\nport = 22")
                .unwrap();
        let text = describe(&config);
        assert!(text.contains("warning: target `ssh`"), "{text}");
        assert!(text.contains("every 60s x3"), "{text}");
        assert!(text.contains("log kept 604800s: 7 files of "), "{text}");
        assert!(text.contains("plus the current one, 8 in all"), "{text}");
    }

    #[test]
    fn check_shows_an_agent_by_its_fingerprint_only() {
        let key = haze_core::sign::base64_encode(&[4; 32]);
        let config = Config::parse(&format!(
            "[[agents.list]]\nname = \"edge\"\npublic_key = \"{key}\"\ntags = [\"dns\"]\n[targets.a]\nhost = \"1.1.1.1\""
        ))
        .unwrap();
        let text = describe(&config);
        assert!(text.contains("agent edge"), "{text}");
        assert!(text.contains(&config.agents[0].fingerprint()), "{text}");
        assert!(!text.contains(&key), "{text}");
        assert!(!config_json(&config).to_string().contains(&key));
    }

    #[test]
    fn config_json_redacts_notify_tokens() {
        let config = Config::parse(
            "[[notify]]\nkind = \"ntfy\"\nurl = \"https://ntfy.sh/x\"\ntoken = \"s3cret\"\n[targets.a]\nhost = \"1.1.1.1\"",
        )
        .unwrap();
        let json = config_json(&config).to_string();
        assert!(!json.contains("s3cret"), "{json}");
        assert!(json.contains("[redacted]"), "{json}");
        assert!(json.contains("\"probe\":\"icmp\""), "{json}");
    }

    #[test]
    fn unknown_keys_are_named_by_the_parser() {
        let error = Config::parse("[targets.a]\nhost = \"1.1.1.1\"\nwobble = 1").unwrap_err();
        assert!(error.contains("wobble"), "{error}");
    }

    #[test]
    fn a_secret_in_a_log_line_never_reaches_the_file() {
        let dir = std::env::temp_dir().join(format!("haze-canary-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        crate::logging::add_secret("canary-token-9999");
        crate::logging::set_console_level(log::LevelFilter::Off);
        crate::logging::init(
            &dir,
            log::LevelFilter::Trace,
            haze_core::config::DEFAULT_LOG_RETENTION,
        );
        log::info!("notify https://ntfy.sh/x failed with canary-token-9999");
        let path = crate::logging::log_path(&dir);
        let mut text = String::new();
        for _ in 0..100 {
            std::thread::sleep(std::time::Duration::from_millis(20));
            text = std::fs::read_to_string(&path).unwrap_or_default();
            if !text.is_empty() {
                break;
            }
        }
        assert!(!text.contains("canary-token-9999"), "{text}");
        assert!(text.contains("[redacted]"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn shipped_examples_parse() {
        for text in [
            include_str!("../../../examples/haze.toml"),
            include_str!("../../../examples/live.toml"),
        ] {
            Config::parse(text).unwrap();
        }
    }

    #[test]
    fn scale_rounds_up_to_a_nice_number() {
        assert_eq!(
            scale_for(Some(Duration::from_millis(8))),
            Duration::from_millis(10)
        );
        assert_eq!(
            scale_for(Some(Duration::from_millis(12))),
            Duration::from_millis(20)
        );
        assert_eq!(
            scale_for(Some(Duration::from_millis(150))),
            Duration::from_millis(200)
        );
        assert_eq!(
            scale_for(Some(Duration::from_micros(30))),
            Duration::from_micros(200)
        );
        assert_eq!(scale_for(None), Duration::from_millis(2));
    }
}
