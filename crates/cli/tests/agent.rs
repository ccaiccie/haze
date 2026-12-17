use std::net::SocketAddr;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use haze_core::Config;
use haze_store::Store;
use haze_web::Hub;
use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpStream};

fn haze() -> Command {
    Command::new(env!("CARGO_BIN_EXE_haze"))
}

async fn proxy(upstream: SocketAddr, cut: Arc<AtomicBool>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut inbound, _)) = listener.accept().await else {
                return;
            };
            if cut.load(Ordering::SeqCst) {
                drop(inbound);
                continue;
            }
            tokio::spawn(async move {
                if let Ok(mut outbound) = TcpStream::connect(upstream).await {
                    let _ = copy_bidirectional(&mut inbound, &mut outbound).await;
                }
            });
        }
    });
    address
}

#[test]
fn keygen_writes_a_private_key_and_prints_the_public_half() {
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("agent.key");
    let out = haze()
        .args(["agent", "keygen", "--json", "--out"])
        .arg(&key)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["fingerprint"].as_str().unwrap().len(), 16);
    assert!(json["public_key"].as_str().unwrap().len() >= 43);
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(&key).unwrap().permissions().mode() & 0o777, 0o600);
    let again = haze().args(["agent", "keygen", "--out"]).arg(&key).output().unwrap();
    assert!(!again.status.success(), "an existing key is not replaced without --force");
    let forced = haze().args(["agent", "keygen", "--force", "--out"]).arg(&key).output().unwrap();
    assert!(forced.status.success());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn steps_missed_while_the_network_was_cut_are_back_filled() {
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("agent.key");
    let made = haze()
        .args(["agent", "keygen", "--json", "--out"])
        .arg(&key)
        .output()
        .unwrap();
    let public_key = serde_json::from_slice::<serde_json::Value>(&made.stdout).unwrap()["public_key"]
        .as_str()
        .unwrap()
        .to_string();

    let probed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let probed_port = probed.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let _ = probed.accept().await;
        }
    });

    let server_dir = dir.path().join("server");
    let config = Config::parse(&format!(
        r#"
[storage]
dir = "{}"

[[agents.list]]
name = "branch"
public_key = "{public_key}"
tags = ["remote"]

[targets.local]
probe = "tcp"
host = "127.0.0.1"
port = {probed_port}
step = "5s"
pings = 1
allow_aggressive = true
tags = ["remote"]
"#,
        server_dir.display()
    ))
    .unwrap();
    let hub = Arc::new(Hub::new(config, &server_dir, haze_web::now_ms()).unwrap());
    let app = haze_web::router(hub).unwrap();
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server_address = server.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(server, app).await.unwrap();
    });
    let cut = Arc::new(AtomicBool::new(false));
    let front = proxy(server_address, cut.clone()).await;

    let data = dir.path().join("agent-data");
    let run_for = 40;
    let child = tokio::task::spawn_blocking({
        let key = key.clone();
        let data = data.clone();
        move || {
            haze()
                .args(["agent", "run", "--name", "branch", "--push-every", "2s", "--for"])
                .arg(format!("{run_for}s"))
                .arg("--server")
                .arg(format!("http://{front}"))
                .arg("--key")
                .arg(key)
                .arg("--data")
                .arg(data)
                .arg("--log-console")
                .arg("off")
                .output()
                .unwrap()
        }
    });

    tokio::time::sleep(Duration::from_secs(10)).await;
    cut.store(true, Ordering::SeqCst);
    let cut_from = haze_web::now_ms();
    tokio::time::sleep(Duration::from_secs(20)).await;
    cut.store(false, Ordering::SeqCst);
    let cut_to = haze_web::now_ms();

    let out = child.await.unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let local = Store::open(&data).unwrap();
    let sent = local.steps("local", 0, i64::MAX).unwrap();
    let remote = Store::open(&server_dir).unwrap();
    let got = remote.steps("local@branch", 0, i64::MAX).unwrap();
    assert!(sent.len() >= 6, "the agent probed {} steps", sent.len());
    let during: Vec<_> = got
        .iter()
        .filter(|s| s.start_ms > cut_from && s.start_ms < cut_to)
        .collect();
    assert!(
        during.len() >= 3,
        "{} steps taken during the cut reached the server",
        during.len()
    );
    let starts = |v: &[haze_core::Step]| v.iter().map(|s| s.start_ms).collect::<Vec<_>>();
    assert_eq!(starts(&sent), starts(&got), "the server holds every step the agent stored, once");
}
