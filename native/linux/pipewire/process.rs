use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub(super) fn installed(tool: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|dir| {
            dir.join(tool)
                .metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
    })
}

/// Own the native client, including on a half-completed open. Drain stderr even
/// for long-running streams so a noisy PipeWire server cannot stall audio.
pub(super) struct Client {
    pub child: Child,
    tool: &'static str,
    stderr: Option<JoinHandle<String>>,
    diagnostic: String,
}

impl Client {
    pub fn spawn(
        tool: &'static str,
        args: &[&str],
        stdin: Stdio,
        stdout: Stdio,
    ) -> Result<Self, String> {
        let mut cmd = Command::new(tool);
        cmd.args(args)
            .stdin(stdin)
            .stdout(stdout)
            .stderr(Stdio::piped());
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::process::CommandExt;
            let parent = std::process::id() as libc::pid_t;
            // Both persistent clients are spawned on their long-lived owner thread.
            // Linux also releases their server objects if the engine is killed.
            unsafe {
                cmd.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    if libc::getppid() != parent {
                        return Err(io::Error::from_raw_os_error(libc::ESRCH));
                    }
                    Ok(())
                });
            }
        }
        let mut child = cmd.spawn().map_err(|e| format!("{tool}: {e}"))?;
        let mut stderr = child.stderr.take().unwrap();
        let reader = thread::spawn(move || {
            let mut tail = Vec::with_capacity(4096);
            let mut buf = [0; 2048];
            while let Ok(n) = stderr.read(&mut buf) {
                if n == 0 {
                    break;
                }
                tail.drain(..(tail.len() + n).saturating_sub(4096));
                tail.extend_from_slice(&buf[..n]);
            }
            String::from_utf8_lossy(&tail).trim().to_owned()
        });
        Ok(Self {
            child,
            tool,
            stderr: Some(reader),
            diagnostic: String::new(),
        })
    }

    fn message(&mut self, exit: ExitStatus) -> String {
        if let Some(reader) = self.stderr.take() {
            self.diagnostic = reader.join().unwrap_or_default();
        }
        if self.diagnostic.is_empty() {
            format!("{}: {exit}", self.tool)
        } else {
            format!("{}: {} ({exit})", self.tool, self.diagnostic)
        }
    }

    pub fn exited(&mut self) -> Option<String> {
        match self.child.try_wait() {
            Ok(None) => None,
            Ok(Some(exit)) => Some(self.message(exit)),
            Err(e) => Some(format!("{}: {e}", self.tool)),
        }
    }

    pub fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.stop();
        if let Some(reader) = self.stderr.take() {
            let _ = reader.join();
        }
    }
}

pub(super) fn run(tool: &'static str, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut client = Client::spawn(tool, args, Stdio::null(), Stdio::piped())?;
    let mut stdout = client.child.stdout.take().unwrap();
    // A graph dump commonly exceeds a pipe's capacity. Drain while waiting,
    // and bound the wait so a dead session cannot hang reconciliation or Drop.
    let reader = thread::spawn(move || {
        let mut out = Vec::new();
        stdout.read_to_end(&mut out).map(|_| out)
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    let result = loop {
        match client.child.try_wait() {
            Ok(Some(exit)) if exit.success() => break Ok(()),
            Ok(Some(exit)) => break Err(client.message(exit)),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(8)),
            Ok(None) => break Err(format!("{tool} timed out")),
            Err(e) => break Err(format!("{tool}: {e}")),
        }
    };
    drop(client);
    let bytes = reader
        .join()
        .map_err(|_| format!("{tool}: stdout reader stopped"))?
        .map_err(|e: io::Error| format!("{tool}: {e}"));
    result.and(bytes)
}
