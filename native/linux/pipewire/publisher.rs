use super::graph::Graph;
use super::process::{installed, Client};
use super::{channel_map, unique, Device, Status, SyncReport, READY_WAIT};
use serde_json::json;
use std::collections::BTreeMap;
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

pub(super) fn engine_node(id: u64, input: bool) -> String {
    format!(
        "io.soundrouter.engine.{id}.{}",
        if input { "read" } else { "write" }
    )
}

struct Endpoint {
    name: String,
    class: &'static str,
    output: bool,
}

fn endpoints(id: u64) -> [Endpoint; 4] {
    [
        Endpoint {
            name: format!("io.soundrouter.device.{id}.sink"),
            class: "Audio/Sink",
            output: false,
        },
        Endpoint {
            name: engine_node(id, true),
            class: "Stream/Output/Audio",
            output: true,
        },
        Endpoint {
            name: engine_node(id, false),
            class: "Stream/Input/Audio",
            output: false,
        },
        Endpoint {
            name: format!("io.soundrouter.device.{id}.source"),
            class: "Audio/Source",
            output: true,
        },
    ]
}

struct Published {
    device: Device,
    owner: String,
    clients: [Client; 2],
}

impl Published {
    fn alive(&mut self) -> Result<(), String> {
        for client in &mut self.clients {
            if let Some(error) = client.exited() {
                return Err(error);
            }
        }
        Ok(())
    }

    fn check(&self, graph: &Graph) -> Result<(), String> {
        let map = channel_map(self.device.channels);
        for end in endpoints(self.device.id) {
            let mut matches = graph.nodes.iter().filter(|n| n.name == end.name);
            let node = matches
                .next()
                .filter(|n| n.class == end.class && n.owner.as_ref() == Some(&self.owner))
                .ok_or_else(|| format!("PipeWire 未发布 {}。", end.name))?;
            if matches.next().is_some() {
                return Err(format!("多个发布者占用了 {}。", end.name));
            }
            let ports = graph.ports(node.id, end.output);
            if ports.len() != map.len()
                || !map
                    .iter()
                    .all(|channel| ports.iter().any(|p| &p.channel == channel))
            {
                return Err(format!(
                    "{} 的端口与请求的声道 {} 不符。",
                    end.name,
                    map.join(",")
                ));
            }
        }
        Ok(())
    }

    fn start(device: &Device) -> Result<Self, String> {
        let ends = endpoints(device.id);
        // Stable names can also belong to another cuttlefish instance. Only
        // the owning processes may remove them. Allow a just-released pair to drain.
        let deadline = Instant::now() + READY_WAIT;
        loop {
            let graph = Graph::read()?;
            let Some(end) = ends.iter().find(|e| graph.named(&e.name).is_some()) else {
                break;
            };
            if Instant::now() >= deadline {
                return Err(format!("PipeWire 节点名 {} 已被占用。", end.name));
            }
            thread::sleep(Duration::from_millis(40));
        }
        let owner = unique("publisher");
        let positions = format!("[ {} ]", channel_map(device.channels).join(", "));
        let props = |end: &Endpoint| {
            json!({
            "node.name": end.name, "node.description": device.name, "media.class": end.class,
            "node.virtual": true, "node.autoconnect": false, "priority.session": 1,
            "cuttlefish.owner": owner, "stream.dont-remix": true, "audio.rate": device.format.sample_rate,
            "node.latency": format!("{}/{}",device.format.buffer_frames,device.format.sample_rate),
            "adapter.auto-port-config": {"mode":"dsp", "position":"preserve", "monitor":end.class == "Audio/Sink"}
        }).to_string()
        };
        let loopback = |capture, playback| {
            Client::spawn(
                "pw-loopback",
                &[
                    "--channels",
                    &device.channels.to_string(),
                    "--channel-map",
                    &positions,
                    "--capture-props",
                    &props(capture),
                    "--playback-props",
                    &props(playback),
                ],
                Stdio::null(),
                Stdio::null(),
            )
        };
        let clients = [loopback(&ends[0], &ends[1])?, loopback(&ends[2], &ends[3])?];
        let mut pair = Self {
            device: device.clone(),
            owner,
            clients,
        };
        let deadline = Instant::now() + READY_WAIT;
        loop {
            // A process exiting during startup is final, an incomplete graph is not.
            pair.alive()?;
            match pair.check(&Graph::read()?) {
                Ok(()) => return Ok(pair),
                Err(e) if Instant::now() >= deadline => return Err(e),
                Err(_) => thread::sleep(Duration::from_millis(40)),
            }
        }
    }
}

#[derive(Default)]
pub struct Publisher {
    held: BTreeMap<u64, Published>,
}

impl Publisher {
    pub fn tools_available() -> bool {
        ["pw-dump", "pw-loopback", "pw-cat", "pw-link"].into_iter().all(installed)
    }

    pub fn sync_configured(&mut self, devices: &[Device], enabled: Result<bool, String>) -> SyncReport {
        if matches!(enabled, Ok(true)) { return self.sync_report(devices); }
        self.held.clear();
        SyncReport {
            status: enabled.err().map_or(Status::Disabled, Status::Failed),
            errors: Vec::new(),
            adjustable_format: false,
        }
    }

    pub fn sync_report(&mut self, devices: &[Device]) -> SyncReport {
        self.held
            .retain(|id, _| devices.iter().any(|d| d.id == *id));
        if !Self::tools_available() {
            return SyncReport {
                status: Status::Unavailable,
                errors: Vec::new(),
                adjustable_format: false,
            };
        }
        let graph = match Graph::read() {
            Ok(g) => g,
            Err(e) => {
                return SyncReport {
                    status: Status::Failed(e),
                    errors: Vec::new(),
                    adjustable_format: false,
                }
            }
        };
        let mut errors = Vec::new();
        for device in devices {
            if device.id == 0 || !(1..=32).contains(&device.channels) || !device.format.valid() {
                errors.push((
                    device.id,
                    format!("{} 的 ID、声道数或虚拟设备格式无效。", device.name),
                ));
                continue;
            }
            if self.held.get_mut(&device.id).is_some_and(|p| {
                p.device == *device && p.alive().is_ok() && p.check(&graph).is_ok()
            }) {
                continue;
            }
            let previous = self.held.remove(&device.id).map(|p| p.device.clone());
            match Published::start(device) {
                Ok(p) => {
                    self.held.insert(device.id, p);
                }
                Err(mut e) => {
                    if let Some(old) = previous.filter(|old| old != device) {
                        match Published::start(&old) {
                            Ok(p) => {
                                self.held.insert(old.id, p);
                            }
                            Err(reason) => e.push_str(&format!(" 恢复原格式失败。{reason}")),
                        }
                    }
                    errors.push((device.id, format!("{}: {e}", device.name)));
                }
            }
        }
        SyncReport {
            status: Status::Ready,
            errors,
            adjustable_format: true,
        }
    }
}
