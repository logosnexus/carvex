//! H-34: a wall-clock stop must not claim full coverage.
//!
//! This is the A.5 S-TIMEBUDGET probe as a test: a large sparse image is
//! stopped with SIGSTOP while the budget expires, then continued. The report
//! must keep `TIME_LIMIT`/`nondeterministic_stop` and report only finished
//! scan bytes, not the declared image size.

#[cfg(unix)]
mod unix {
    use std::fs::File;
    use std::process::{Command, Stdio};
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    const IMAGE_SIZE: u64 = 4 * 1024 * 1024 * 1024;

    fn signal(pid: u32, name: &str) {
        let status = Command::new("kill")
            .args(["-s", name, &pid.to_string()])
            .status()
            .unwrap_or_else(|e| panic!("cannot run kill -s {name}: {e}"));
        assert!(status.success(), "kill -s {name} {pid} failed");
    }

    #[test]
    fn sigstop_after_the_time_budget_reports_partial_coverage() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("slow.img");
        let file = File::create(&image).unwrap();
        file.set_len(IMAGE_SIZE).unwrap();
        drop(file);
        let out = dir.path().join("out");
        let report_path = dir.path().join("report.json");

        let mut child = Command::new(env!("CARGO_BIN_EXE_carvex"))
            .args([
                "scan",
                image.to_str().unwrap(),
                "-o",
                out.to_str().unwrap(),
                "--mode",
                "raw",
                "--no-fs",
                "--threads",
                "1",
                "--quiet",
                "--time-budget",
                "1",
                "--json-report",
                report_path.to_str().unwrap(),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn carvex");

        sleep(Duration::from_millis(100));
        signal(child.id(), "STOP");
        sleep(Duration::from_millis(1_600));
        signal(child.id(), "CONT");

        let deadline = Instant::now() + Duration::from_secs(30);
        let status = loop {
            if let Some(status) = child.try_wait().expect("wait for carvex") {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                panic!("carvex did not exit after SIGCONT");
            }
            sleep(Duration::from_millis(20));
        };
        assert_eq!(status.code(), Some(3), "expected an incomplete exit");

        let report: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&report_path).unwrap()).unwrap();
        let warnings = report["warnings"].as_array().unwrap();
        assert!(
            warnings.iter().any(|w| w["code"] == "TIME_LIMIT"),
            "missing TIME_LIMIT: {report}"
        );
        assert_eq!(report["nondeterministic_stop"], true);
        assert_eq!(report["interrupted"], false);
        assert_eq!(report["image_size"], IMAGE_SIZE);
        let scanned = report["bytes_scanned"].as_u64().unwrap();
        assert!(
            scanned < IMAGE_SIZE,
            "time-budget stop claimed full coverage: {scanned} of {IMAGE_SIZE}"
        );
        let duration_ms = report["duration_ms"].as_u64().unwrap();
        let throughput = report["throughput_mib_s"].as_f64().unwrap();
        let expected = if duration_ms > 0 {
            scanned as f64 / (duration_ms as f64 / 1000.0) / (1024.0 * 1024.0)
        } else {
            0.0
        };
        assert!(
            (throughput - expected).abs() < 1.0,
            "throughput {throughput} does not match {scanned} bytes / {duration_ms} ms"
        );
    }

    /// H-34: the 8 GiB sparse probe must credit the chunks that finished
    /// before the wall-clock budget expired. A zero is the regression this
    /// guards; full coverage would be the old false 100 %.
    #[test]
    fn eight_gib_budget_credits_the_finished_chunks() {
        const EIGHT_GIB: u64 = 8 * 1024 * 1024 * 1024;
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("sparse.img");
        let file = File::create(&image).unwrap();
        file.set_len(EIGHT_GIB).unwrap();
        drop(file);
        let out = dir.path().join("out");
        let report_path = dir.path().join("report.json");

        let mut child = Command::new(env!("CARGO_BIN_EXE_carvex"))
            .args([
                "scan",
                image.to_str().unwrap(),
                "-o",
                out.to_str().unwrap(),
                "--mode",
                "raw",
                "--no-fs",
                "--threads",
                "1",
                "--quiet",
                "--time-budget",
                "1",
                "--json-report",
                report_path.to_str().unwrap(),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn carvex");

        let deadline = Instant::now() + Duration::from_secs(120);
        let status = loop {
            if let Some(status) = child.try_wait().expect("wait for carvex") {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                panic!("carvex did not honour the time budget");
            }
            sleep(Duration::from_millis(20));
        };
        assert_eq!(status.code(), Some(3), "expected an incomplete exit");

        let report: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&report_path).unwrap()).unwrap();
        let warnings = report["warnings"].as_array().unwrap();
        assert!(
            warnings.iter().any(|w| w["code"] == "TIME_LIMIT"),
            "missing TIME_LIMIT: {report}"
        );
        assert_eq!(report["nondeterministic_stop"], true);
        assert_eq!(report["interrupted"], false);
        assert_eq!(report["image_size"], EIGHT_GIB);
        let scanned = report["bytes_scanned"].as_u64().unwrap();
        assert!(
            scanned > 0,
            "time-budget stop reported no scanned bytes after a second of work"
        );
        assert!(
            scanned < EIGHT_GIB,
            "time-budget stop claimed full coverage: {scanned} of {EIGHT_GIB}"
        );
        let duration_ms = report["duration_ms"].as_u64().unwrap();
        let throughput = report["throughput_mib_s"].as_f64().unwrap();
        // duration_ms truncates the elapsed time to whole milliseconds, so
        // the exact rate lies between scanned/(duration+1) and
        // scanned/duration.
        let ms = duration_ms.max(1) as f64 / 1000.0;
        let lo = scanned as f64 / (ms + 0.001) / (1024.0 * 1024.0);
        let hi = scanned as f64 / ms / (1024.0 * 1024.0);
        assert!(
            throughput >= lo - 1.0 && throughput <= hi + 1.0,
            "throughput {throughput} does not match {scanned} bytes / {duration_ms} ms"
        );
    }
}
