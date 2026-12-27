//! End-to-end run of `pinger monitor` using TCP targets on localhost, so it
//! needs neither ICMP permissions nor internet access.

use std::net::TcpListener;
use std::path::Path;
use std::process::Command;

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
    let output = Command::new(env!("CARGO_BIN_EXE_pinger"))
        .args(["monitor", "--duration", "1s", "a=127.0.0.1", "a=127.0.0.2"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("two targets are named 'a'"));
}
