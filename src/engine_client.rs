use crate::ipc::Client;
use serde_json::{json, Value};
use std::io::{self, BufRead, BufReader, Write};
#[cfg(not(windows))]
use std::process::{Command, Stdio};
#[cfg(windows)]
#[path = "../native/windows/launcher.rs"]
mod launcher;

impl Client {
    /// Only explicit starts and opening the desktop may launch an engine.
    /// Child handles are reaped, never killed when the client goes away.
    pub fn ensure_running(&self, publish: bool) -> Result<Value, String> {
        let connected = || match self.stream() {
            Ok(stream) => self.send(stream, json!({"op":"status"})).map(Some),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                Ok(None)
            }
            Err(e) => Err(e.to_string()),
        };
        if let Some(status) = connected()? {
            return Ok(status);
        }
        let _guard = self.launch_guard()?;
        if let Some(status) = connected()? {
            return Ok(status);
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        #[cfg(windows)]
        let stdout = launcher::spawn(&exe, &self.store, publish)
            .map_err(|e| format!("无法启动音频引擎：{e}"))?;
        #[cfg(not(windows))]
        let stdout = {
            let mut cmd = Command::new(exe);
            cmd.args(["engine", "serve", "--announce", "--config"])
                .arg(&self.store)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            if !publish {
                cmd.arg("--no-virtual-devices");
            }
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                cmd.process_group(0);
            }
            let mut child = cmd.spawn().map_err(|e| format!("无法启动音频引擎：{e}"))?;
            let stdout = child.stdout.take().unwrap();
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            stdout
        };
        let mut line = String::new();
        let read = BufReader::new(stdout).read_line(&mut line);
        read.map_err(|e| e.to_string())?;
        // A concurrent launcher may have won the writer lock.
        let result = serde_json::from_str::<Result<(), String>>(&line)
            .unwrap_or_else(|_| Err("引擎未报告启动结果。".into()));
        let stream = self
            .stream()
            .map_err(|e| result.err().unwrap_or_else(|| e.to_string()))?;
        self.send(stream, json!({"op":"status"}))
    }
}

pub fn serve(client: &Client, publish: bool, announce: bool) -> Result<(), String> {
    let report = |value: &Result<(), String>| {
        if announce {
            let mut out = io::stdout().lock();
            let _ = serde_json::to_writer(&mut out, value);
            let _ = writeln!(out);
            let _ = out.flush();
        }
    };
    let result = crate::plugins::host_service::serve(|| {
        client.serve(publish, || {
            report(&Ok(()));
            if !announce {
                eprintln!(
                    "音频引擎 {} · {}",
                    std::process::id(),
                    client.store.display()
                );
            }
        })
    });
    if result.is_err() {
        report(&result);
    }
    result
}
