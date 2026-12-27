//! End-to-end run of `pinger monitor` using TCP targets on localhost, so it
//! needs neither ICMP permissions nor internet access.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Stdio};

fn rows(dir: &Path, prefix: &str) -> Vec<csv::StringRecord> {
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(prefix))
        .collect();
    paths.sort();
    assert!(!paths.is_empty(), "no {prefix} files in {}", dir.display());
    paths
        .iter()
        .flat_map(|p| csv::Reader::from_path(p).unwrap().into_records().map(Result::unwrap).collect::<Vec<_>>())
        .collect()
}

#[test]
fn monitor_records_samples_and_outages() {
    let dir = tempfile::tempdir().unwrap();
    let up = TcpListener::bind("127.0.0.1:0").unwrap();
    // A port that was just free is very likely still closed: connections are refused.
    let down_port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();

    let output = Command::new(env!("CARGO_BIN_EXE_pinger"))
        .current_dir(dir.path())
        .args(["monitor", "--interval", "200ms", "--timeout", "150ms", "--threshold", "2"])
        .args(["--duration", "1500ms", "--summary-every", "0", "--out-dir"])
        .arg(dir.path())
        .arg(format!("up=tcp://127.0.0.1:{}", up.local_addr().unwrap().port()))
        .arg(format!("down=tcp://127.0.0.1:{down_port}"))
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "stdout:\n{stdout}\nstderr:\n{}", String::from_utf8_lossy(&output.stderr));
    assert!(stdout.contains("OUTAGE     down"), "{stdout}");
    assert!(!stdout.contains("\x1b["), "no colour codes when not writing to a terminal");

    let samples = rows(dir.path(), "samples-");
    let status = |target: &str| samples.iter().filter(|r| &r[1] == target).map(|r| r[5].to_owned()).collect::<Vec<_>>();
    let (up_status, down_status) = (status("up"), status("down"));
    assert!(up_status.len() >= 5, "{up_status:?}");
    assert!(up_status.iter().all(|s| s == "ok"), "{up_status:?}");
    // Lost probes keep the same rate as answered ones.
    assert!(down_status.len() + 1 >= up_status.len(), "{down_status:?} vs {up_status:?}");
    assert!(down_status.iter().all(|s| s == "error"), "{down_status:?}");

    let events: Vec<(String, String)> =
        rows(dir.path(), "events-").iter().map(|r| (r[1].to_owned(), r[2].to_owned())).collect();
    let expected =
        [("monitor_started", ""), ("outage_started", "down"), ("outage_ended", "down"), ("monitor_stopped", "")];
    assert_eq!(events, expected.map(|(e, t)| (e.to_owned(), t.to_owned())));

    let report = dir.path().join("report.html");
    let output = Command::new(env!("CARGO_BIN_EXE_pinger"))
        .args(["report", "--output"])
        .arg(&report)
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "stderr:\n{}", String::from_utf8_lossy(&output.stderr));
    let html = std::fs::read_to_string(&report).unwrap();
    assert!(html.contains("<h1>Connection quality report</h1>"));
    assert!(
        html.contains("1 interruption that affected only some targets"),
        "both targets are local, so not an internet outage"
    );
}

#[test]
fn rejects_duplicate_target_names() {
    let dir = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_pinger"))
        .current_dir(dir.path())
        .args(["monitor", "--duration", "1s", "a=127.0.0.1", "a=127.0.0.2"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("two targets are named 'a'"));
    assert!(!dir.path().join("pinger.toml").exists(), "a rejected command must not be saved");
}

/// Runs `pinger monitor` in `dir` for a moment and returns (success, stdout, stderr).
fn monitor(dir: &Path, args: &[&str]) -> (bool, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_pinger"))
        .current_dir(dir)
        .args(["monitor", "--duration", "300ms"])
        .args(args)
        .output()
        .unwrap();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    (output.status.success(), text(&output.stdout), text(&output.stderr))
}

#[test]
fn first_run_saves_settings_and_later_runs_use_them() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("pinger.toml");
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("tcp://127.0.0.1:{}", server.local_addr().unwrap().port());

    let (ok, stdout, stderr) = monitor(dir.path(), &["-i", "200ms", "-o", "data", &format!("first={address}")]);
    assert!(ok, "{stderr}");
    assert!(stdout.contains("Settings saved to"), "{stdout}");
    let saved = std::fs::read_to_string(&config).unwrap();
    assert!(!saved.contains("duration") && saved.contains("dashboard = true"), "{saved}");

    let (ok, stdout, stderr) = monitor(dir.path(), &[]);
    assert!(ok, "{stderr}");
    assert!(stdout.contains("every 200ms") && stdout.contains("Using settings from"), "{stdout}");
    assert!(rows(&dir.path().join("data"), "samples-").iter().all(|r| &r[1] == "first"));

    let (ok, stdout, stderr) = monitor(dir.path(), &["--no-dashboard"]);
    assert!(ok, "{stderr}");
    assert!(!stdout.contains("Dashboard:") && stdout.contains("file not changed"), "{stdout}");

    let (ok, stdout, stderr) = monitor(dir.path(), &["-i", "250ms", &format!("other={address}")]);
    assert!(ok, "{stderr}");
    assert!(stdout.contains("every 250ms") && stdout.contains("file not changed"), "{stdout}");
    assert!(stdout.contains("other") && !stdout.contains("first"), "{stdout}");
    assert_eq!(std::fs::read_to_string(&config).unwrap(), saved);

    std::fs::write(&config, format!("treshold = 5\n{saved}")).unwrap();
    let (ok, _, stderr) = monitor(dir.path(), &[]);
    assert!(!ok && stderr.contains("treshold"), "{stderr}");
}

#[test]
fn dashboard_shows_live_results() {
    let dir = tempfile::tempdir().unwrap();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_pinger"))
        .current_dir(dir.path())
        .args(["monitor", "--interval", "200ms", "--duration", "3s"])
        .arg(format!("web=tcp://{}", server.local_addr().unwrap()))
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // Kept open until the end, so that the monitor can go on printing.
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines().map(Result::unwrap);
    let address = lines.find_map(|l| l.split_once("Dashboard: http://").map(|(_, a)| a.to_owned())).unwrap();
    lines.find(|l| l.contains("seq=2")).unwrap();

    let get = |path: &str, host: &str| {
        let mut stream = TcpStream::connect(&address).unwrap();
        write!(stream, "GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    };
    assert!(get("/", &address).contains("<title>pinger</title>"));
    let targets = get("/targets", &address);
    assert!(targets.starts_with("HTTP/1.1 200") && targets.contains(r#""name":"web""#), "{targets}");
    assert!(targets.contains(r#""status":"up""#), "{targets}");
    let history = get("/history", &address);
    assert!(history.contains(r#""monitored":[["#) && history.contains(r#""outages":[]"#), "{history}");
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis();
    let period = get(&format!("/history?from={}&to={}", now - 60_000, now + 60_000), &address);
    assert!(period.starts_with("HTTP/1.1 200") && period.contains(r#""monitored":[["#), "{period}");
    assert!(get("/history?from=0&to=1", &address).contains("no samples-YYYY-MM-DD.csv files"));
    assert!(get("/history?from=2&to=1", &address).starts_with("HTTP/1.1 400"));
    assert!(get("/targets", "example.com").starts_with("HTTP/1.1 403"), "other host names are refused");

    lines.for_each(drop);
    assert!(child.wait().unwrap().success());
}
