//! L5 (D-122): the third SIGINT leaves a run that cannot stop cooperatively.
//!
//! The image comes from a stdin pipe that nobody writes to, so the run sits in
//! a blocking `read(2)` while it spools the image: no stop check can run
//! there, exactly as with a hung network mount or a stalled `syncfs`. One
//! SIGINT only asks for a stop, a second only forces the clean unwind (H-60,
//! D-109: it never exits from the handler), and the third exits 130 at once.
//! Linux only: the test waits for the handler through `/proc`.

#[cfg(target_os = "linux")]
mod linux {
    use std::fs;
    use std::io::Read;
    use std::process::{Child, Command, Stdio};
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    /// Kills the child on every path, including a failed assertion.
    struct Guard(Child);

    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// `SigCgt` in `/proc/<pid>/status` has bit 1 (signal 2, SIGINT) set once
    /// the `ctrlc` handler is installed; a SIGINT sent earlier would kill the
    /// process with the default action instead of reaching the handler.
    fn sigint_handler_installed(pid: u32) -> bool {
        let Ok(status) = fs::read_to_string(format!("/proc/{pid}/status")) else {
            return false;
        };
        status
            .lines()
            .find_map(|line| line.strip_prefix("SigCgt:"))
            .and_then(|mask| u64::from_str_radix(mask.trim(), 16).ok())
            .is_some_and(|mask| mask & (1 << 1) != 0)
    }

    fn send_sigint(pid: u32) {
        let status = Command::new("kill")
            .args(["-s", "INT", &pid.to_string()])
            .status()
            .expect("run kill");
        assert!(status.success(), "kill -s INT {pid} failed");
    }

    #[test]
    fn the_third_sigint_exits_130_while_the_first_two_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        let mut child = Command::new(env!("CARGO_BIN_EXE_carvex"))
            .args([
                "scan",
                "-",
                "-o",
                out.to_str().unwrap(),
                "--mode",
                "raw",
                "--no-fs",
                "--quiet",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn carvex");
        let pid = child.id();
        // Keep the write end open and silent so the spool read never returns.
        let stdin = child.stdin.take();
        let stderr = child.stderr.take();
        let mut guard = Guard(child);

        let deadline = Instant::now() + Duration::from_secs(30);
        while !sigint_handler_installed(pid) {
            assert!(
                Instant::now() < deadline,
                "carvex never installed its SIGINT handler"
            );
            sleep(Duration::from_millis(20));
        }

        send_sigint(pid);
        sleep(Duration::from_millis(200));
        send_sigint(pid);
        sleep(Duration::from_millis(800));
        assert!(
            guard.0.try_wait().unwrap().is_none(),
            "two SIGINTs must not end a run that cannot stop (D-109)"
        );

        send_sigint(pid);
        let deadline = Instant::now() + Duration::from_secs(15);
        let status = loop {
            if let Some(status) = guard.0.try_wait().unwrap() {
                break status;
            }
            assert!(
                Instant::now() < deadline,
                "the third SIGINT did not end the run"
            );
            sleep(Duration::from_millis(20));
        };
        assert_eq!(status.code(), Some(130), "exit status: {status:?}");

        let mut notices = String::new();
        stderr.unwrap().read_to_string(&mut notices).unwrap();
        assert!(notices.contains("second interrupt"), "stderr: {notices}");
        assert!(notices.contains("third interrupt"), "stderr: {notices}");
        drop(stdin);
    }
}
