//! `shell.exec`: the one tool that is off unless the policy turns it on,
//! gated by owner approval whenever approvals are required, and run with a
//! scrubbed environment, inside the agent's workspace, with a deadline.
//!
//! This is a *boundary by convention*, not a sandbox: on a board that needs
//! one, run the daemon under a systemd unit with `DynamicUser=yes`,
//! `ProtectSystem=strict` and `PrivateTmp=yes` (docs/CHARTER.md shows the
//! unit). The kernel never pretends otherwise.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use qroom_core::json::Json;

/// Most bytes of stdout or stderr kept.
pub const OUTPUT_LIMIT: usize = 64 * 1024;
/// Longest wall-clock time a command may take.
pub const MAX_TIMEOUT_MS: u64 = 10_000;
/// Longest a command string may be.
pub const CMD_LIMIT: usize = 4096;

/// What a command produced.
#[derive(Debug, Clone, PartialEq)]
pub struct ExecResult {
    /// Exit code, or `None` if it was killed.
    pub status: Option<i32>,
    /// Stdout, truncated to [`OUTPUT_LIMIT`] bytes.
    pub stdout: String,
    /// Stderr, truncated to [`OUTPUT_LIMIT`] bytes.
    pub stderr: String,
    /// Whether the deadline hit.
    pub timed_out: bool,
    /// Wall-clock time.
    pub duration_ms: u64,
}

impl ExecResult {
    /// Serialize.
    pub fn to_json(&self) -> Json {
        Json::obj(vec![
            (
                "status",
                self.status.map_or(Json::Null, |s| Json::i(s as i64)),
            ),
            ("stdout", Json::s(self.stdout.clone())),
            (
                "stdout_truncated",
                Json::Bool(self.stdout.len() >= OUTPUT_LIMIT),
            ),
            ("stderr", Json::s(self.stderr.clone())),
            (
                "stderr_truncated",
                Json::Bool(self.stderr.len() >= OUTPUT_LIMIT),
            ),
            ("timed_out", Json::Bool(self.timed_out)),
            ("duration_ms", Json::i(self.duration_ms as i64)),
        ])
    }
}

/// Read up to the limit, then keep draining so a chatty child never blocks.
fn drain<R: Read + Send + 'static>(stream: R) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut kept = Vec::new();
        let mut s = stream;
        let _ = s.by_ref().take(OUTPUT_LIMIT as u64).read_to_end(&mut kept);
        let mut sink = [0u8; 4096];
        while let Ok(n) = s.read(&mut sink) {
            if n == 0 {
                break;
            }
        }
        let kept: Vec<u8> = kept.into_iter().take(OUTPUT_LIMIT).collect();
        String::from_utf8_lossy(&kept).into_owned()
    })
}

/// Kill the whole process group (the shell and anything it started), then
/// reap the shell. The group is addressed by its negative id — `kill <pid>`
/// would only take the shell and leave its children holding the pipes.
/// `kill` is a program, not a syscall, so no `libc` is needed; if it is
/// missing the shell alone is killed.
#[cfg(unix)]
fn kill_group(pid: u32, child: &mut std::process::Child) {
    let _ = Command::new("/bin/kill")
        .arg("-KILL")
        .arg("--")
        .arg(format!("-{pid}"))
        .status();
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(not(unix))]
fn kill_group(_pid: u32, child: &mut std::process::Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Run `cmd` through `/bin/sh -c` in `cwd`, with nothing inherited from the
/// daemon except a fixed `PATH` and `HOME`. Returns `Err` only if the process
/// could not be started.
pub fn exec(cmd: &str, cwd: &Path, timeout_ms: u64) -> Result<ExecResult, String> {
    if cmd.is_empty() || cmd.len() > CMD_LIMIT {
        return Err(format!("command must be 1..={CMD_LIMIT} bytes"));
    }
    let timeout = Duration::from_millis(timeout_ms.clamp(100, MAX_TIMEOUT_MS));
    let started = Instant::now();
    let mut command = Command::new("/bin/sh");
    command
        .arg("-c")
        .arg(cmd)
        .current_dir(cwd)
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("HOME", cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // The command gets a process group of its own, so a deadline kills its
    // children too — otherwise an orphaned grandchild holds the pipes open.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("cannot start /bin/sh: {e}"))?;
    let pid = child.id();
    let out = child.stdout.take().map(drain);
    let err = child.stderr.take().map(drain);
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if started.elapsed() >= timeout {
                    kill_group(pid, &mut child);
                    timed_out = true;
                    break None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(format!("cannot wait for the command: {e}")),
        }
    };
    Ok(ExecResult {
        status: status.and_then(|s| s.code()),
        stdout: out.map_or_else(String::new, |h| h.join().unwrap_or_default()),
        stderr: err.map_or_else(String::new, |h| h.join().unwrap_or_default()),
        timed_out,
        duration_ms: started.elapsed().as_millis() as u64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("qroom-sh-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn runs_in_the_workspace_with_a_clean_environment() {
        let dir = tmp("env");
        let r = exec(
            "echo $HOME; pwd; env | grep -c QROOM_SHOULD_NOT_EXIST || true",
            &dir,
            1000,
        )
        .unwrap();
        let mut lines = r.stdout.lines();
        assert_eq!(lines.next().unwrap(), dir.to_string_lossy());
        assert_eq!(lines.next().unwrap(), dir.to_string_lossy());
        assert_eq!(
            lines.next(),
            Some("0"),
            "nothing from the daemon's environment leaks in"
        );
        let r2 = exec("echo hi >&2; exit 3", &dir, 1000).unwrap();
        assert_eq!((r2.status.unwrap(), r2.stderr.trim()), (3, "hi"));
        assert_eq!(r2.to_json().get("stderr").unwrap(), &Json::s("hi\n"));
        assert_eq!(r2.to_json().bool("timed_out"), Some(false));
        assert!(r2.duration_ms < 5_000);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_hanging_command_is_killed_and_a_flooding_one_does_not_deadlock() {
        let dir = tmp("hang");
        let r = exec("sleep 30", &dir, 200).unwrap();
        assert!(r.timed_out && r.status.is_none(), "{r:?}");
        assert!((200..5_000).contains(&r.duration_ms), "{}", r.duration_ms);
        let r = exec("head -c 300000 /dev/zero | tr '\\0' x", &dir, 2000).unwrap();
        assert_eq!(r.status, Some(0));
        assert_eq!(r.stdout.len(), OUTPUT_LIMIT);
        assert_eq!(r.to_json().bool("stdout_truncated"), Some(true));
        assert_eq!(
            exec("", &dir, 100).unwrap_err(),
            "command must be 1..=4096 bytes"
        );
        assert!(exec(&"x".repeat(5000), &dir, 100).is_err());
        assert!(exec("exit 0", Path::new("/nonexistent-dir-xyz"), 100).is_err());
        assert!(exec("exit 0", &dir, 0).is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
