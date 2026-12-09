use std::{
    io::{self, Read},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use crate::virtual_audio::usbip::{self, Transport, VERSION};
const LOOPBACK: &str = "127.0.0.1";
const MAX_OUTPUT: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Target {
    port: String,
    bus: String,
}

impl Target {
    pub(super) fn new(port: u16, bus: &str) -> Result<Self, String> {
        if port < 1024
            || bus.is_empty()
            || bus.len() > 31
            || !bus.as_bytes()[0].is_ascii_alphanumeric()
            || !bus
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_'))
        {
            return Err("UAC2 Host 返回了无效的 USB/IP 导入地址。".into());
        }
        Ok(Self {
            port: port.to_string(),
            bus: bus.into(),
        })
    }

    pub(super) fn listed(&self, listing: &str) -> bool {
        let url = format!("usbip://{LOOPBACK}:{}/{}", self.port, self.bus);
        listing
            .lines()
            .any(|line| line.trim().strip_prefix("-> ") == Some(url.as_str()))
    }
}

#[derive(Clone, Copy)]
pub(super) enum Request<'a> {
    Ports,
    Attach(&'a Target),
    Stop(&'a Target),
}

impl Request<'_> {
    fn arguments(&self) -> Vec<&str> {
        match self {
            Self::Ports => vec!["port"],
            Self::Attach(target) | Self::Stop(target) => {
                let mut args = vec![
                    "--tcp-port",
                    &target.port,
                    "attach",
                    "-r",
                    LOOPBACK,
                    "-b",
                    &target.bus,
                ];
                if matches!(self, Self::Attach(_)) {
                    args.extend(["--once", "--receive-mode", "low-latency"]);
                } else {
                    args.push("--stop");
                }
                args
            }
        }
    }

    pub(super) fn command(&self) -> String {
        match usbip::installed() {
            Ok(Transport::Installed(path)) => self.command_at(&path),
            _ => format!("usbip.exe {}", self.arguments().join(" ")),
        }
    }

    fn command_at(&self, path: &Path) -> String {
        format!("& '{}' {}", path.to_string_lossy().replace('\'', "''"), self.arguments().join(" "))
    }
}

#[derive(Default)]
pub(super) struct Client {
    verified: Option<PathBuf>,
}

impl Client {
    pub(super) fn run(
        &mut self,
        request: Request<'_>,
        deadline: Instant,
    ) -> Result<String, String> {
        let path = match usbip::installed().map_err(|error| error.to_string())? {
            Transport::Installed(path) => path,
            Transport::Missing => return Err(usbip::MISSING.into()),
            Transport::Conflict => return Err(usbip::CONFLICT.into()),
        };
        if self.verified.as_ref() != Some(&path) {
            let version = execute(&path, &["--version"], deadline)?;
            if version.trim() != VERSION {
                return Err(format!(
                    "需要 usbip-win2 {VERSION}，{} 报告 {version:?}。",
                    path.display()
                ));
            }
            self.verified = Some(path);
        }
        execute(
            self.verified.as_ref().unwrap(),
            &request.arguments(),
            deadline,
        )
    }
}

fn execute(path: &Path, args: &[&str], deadline: Instant) -> Result<String, String> {
    if Instant::now() >= deadline {
        return Err("USB/IP 控制操作超时。".into());
    }
    let output = || -> io::Result<_> {
        let (reader, writer) = io::pipe()?;
        let mut child = Command::new(path)
            .args(args)
            .creation_flags(0x08000000)
            .stdin(Stdio::null())
            .stdout(writer.try_clone()?)
            .stderr(writer)
            .spawn()?;
        let reader = thread::spawn(move || {
            let mut bytes = Vec::new();
            reader
                .take((MAX_OUTPUT + 1) as u64)
                .read_to_end(&mut bytes)
                .map(|_| bytes)
        });
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "USB/IP 控制操作超时",
                ));
            }
            thread::sleep(Duration::from_millis(20));
        };
        let bytes = reader
            .join()
            .map_err(|_| io::Error::other("usbip output reader stopped"))??;
        if bytes.len() > MAX_OUTPUT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "USB/IP 命令输出过长",
            ));
        }
        Ok((status, String::from_utf8_lossy(&bytes).trim().to_owned()))
    };
    match output() {
        Ok((status, text)) if status.success() => Ok(text),
        Ok((status, text)) => Err(format!("usbip.exe {}：{status} {text}", args.join(" "))),
        Err(error) => Err(format!("usbip.exe {}：{error}", args.join(" "))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_only_address_the_owned_loopback_export_and_keep_the_descriptor_serial() {
        let target = Target::new(49321, "export-42").unwrap();
        assert_eq!(Request::Attach(&target).command_at(Path::new(r"D:\Apps' local\USBip\usbip.exe")), r"& 'D:\Apps'' local\USBip\usbip.exe' --tcp-port 49321 attach -r 127.0.0.1 -b export-42 --once --receive-mode low-latency");
        assert_eq!(
            Request::Attach(&target).arguments(),
            [
                "--tcp-port",
                "49321",
                "attach",
                "-r",
                "127.0.0.1",
                "-b",
                "export-42",
                "--once",
                "--receive-mode",
                "low-latency"
            ]
        );
        assert_eq!(
            Request::Stop(&target).arguments(),
            [
                "--tcp-port",
                "49321",
                "attach",
                "-r",
                "127.0.0.1",
                "-b",
                "export-42",
                "--stop"
            ]
        );
        let other = "Port 01: device in use at full speed\r\n   -> usbip://127.0.0.1:49321/export-420\r\n\
                     Port 02: device in use at full speed\r\n   -> usbip://127.0.0.1:49322/export-42\r\n\
                     Port 03: device in use at full speed\r\n   -> usbip://192.0.2.1:49321/export-42";
        assert!(!target.listed(other));
        assert!(target.listed(&format!("{other}\r\nPort 04: device in use at full speed\r\n   -> usbip://127.0.0.1:49321/export-42\r\n   -> remote bus/dev: 001/004")));
        for bus in ["", "-a", "x/y", "x & y", "a\0b"] {
            assert!(Target::new(49321, bus).is_err());
        }
        assert!(Target::new(0, "ok").is_err());
    }
}
