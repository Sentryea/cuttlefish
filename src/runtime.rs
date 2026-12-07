//! Owns routing and device synchronization independently of window painting.

use crate::{audio, model, virtual_audio};
use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use virtual_audio::{Status, SyncReport};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum RunKey {
    Profile(u64),
    Device(u64),
}

impl RunKey {
    fn of(profile: &model::Profile) -> Self {
        profile
            .device_id
            .map_or(Self::Profile(profile.id), Self::Device)
    }
}

type Manifest = Vec<virtual_audio::Device>;

struct Driver {
    request: Option<Sender<Manifest>>,
    response: Receiver<(Manifest, SyncReport)>,
    desired: Manifest,
    published: Manifest,
    retry_at: Instant,
    pending: bool,
    status: Status,
    errors: BTreeMap<u64, String>,
    adjustable_format: bool,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Driver {
    fn new() -> Self {
        let (request, requests) = mpsc::channel::<Manifest>();
        let (results, response) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            #[cfg(target_os = "linux")]
            let mut publisher = virtual_audio::Publisher::default();
            for manifest in requests {
                #[cfg(target_os = "linux")]
                let report = publisher.sync_report(&manifest);
                #[cfg(not(target_os = "linux"))]
                let report = virtual_audio::sync_report(&manifest);
                if results.send((manifest, report)).is_err() {
                    break;
                }
            }
        });
        Self {
            request: Some(request),
            worker: Some(worker),
            response,
            desired: Vec::new(),
            published: Vec::new(),
            errors: BTreeMap::new(),
            retry_at: Instant::now(),
            pending: false,
            status: Status::Checking,
            adjustable_format: false,
        }
    }

    fn update(&mut self, devices: &[model::VirtualDevice]) {
        let desired: Manifest = devices
            .iter()
            .filter(|d| d.enabled)
            .map(manifest_entry)
            .collect();
        if desired != self.desired {
            self.desired = desired;
            self.errors.clear();
            self.retry_at = Instant::now();
        }
        while let Ok((manifest, report)) = self.response.try_recv() {
            self.adjustable_format = report.adjustable_format;
            self.status = report.status;
            let errors: BTreeMap<_, _> = report.errors.into_iter().collect();
            if self.status == Status::Ready {
                self.published = manifest
                    .iter()
                    .filter(|device| !errors.contains_key(&device.id))
                    .cloned()
                    .collect();
                // The next request publishes edits made while this one was in flight.
                if manifest != self.desired {
                    self.retry_at = Instant::now();
                }
            } else if self.status == Status::Unavailable {
                self.published.clear();
            }
            self.errors = if manifest == self.desired {
                errors
            } else {
                BTreeMap::new()
            };
            self.pending = false;
        }
        if !self.pending && Instant::now() >= self.retry_at {
            self.pending = self
                .request
                .as_ref()
                .is_some_and(|tx| tx.send(self.desired.clone()).is_ok());
            self.retry_at = Instant::now() + Duration::from_secs(4);
        }
    }

    fn active_format_matches(&self, device: &model::VirtualDevice) -> bool {
        device.enabled
            && self.published.iter().any(|current| {
                current.id == device.id
                    && current.channels == device.channels
                    && current.format == device.format
            })
    }

    fn status_for(&self, device: &model::VirtualDevice) -> Status {
        if !device.enabled {
            return if self.published.iter().any(|current| current.id == device.id) {
                Status::Checking
            } else {
                Status::Disabled
            };
        }
        if let Some(error) = self.errors.get(&device.id) {
            return Status::Failed(error.clone());
        }
        if self.status != Status::Ready {
            return self.status.clone();
        }
        if self.published.contains(&manifest_entry(device)) {
            Status::Ready
        } else {
            Status::Checking
        }
    }
}

fn manifest_entry(device: &model::VirtualDevice) -> virtual_audio::Device {
    virtual_audio::Device {
        id: device.id,
        name: device.name.clone(),
        channels: device.channels,
        format: device.format,
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        self.request.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[derive(Clone, Default, PartialEq)]
struct Configuration {
    profiles: Vec<model::Profile>,
    devices: Vec<model::VirtualDevice>,
}

#[derive(Clone, Default)]
pub struct Snapshot {
    pub profiles: BTreeMap<u64, audio::Shared>,
    pub devices: Vec<(u64, Status)>,
    pub adjustable_format: bool,
}

enum Command {
    Configure(Configuration),
    Stop,
}

struct Running {
    engine: audio::Engine,
    plan: audio::Plan,
}

/// The UI sends changes and reads snapshots; hiding it has no effect on audio.
pub struct Service {
    commands: Sender<Command>,
    state: Arc<Mutex<Snapshot>>,
    sent: Configuration,
    worker: Option<JoinHandle<()>>,
    stopping: bool,
}

impl Service {
    pub fn new(publish: bool) -> Self {
        let (commands, inbox) = mpsc::channel();
        let state = Arc::new(Mutex::new(Snapshot::default()));
        let shared = Arc::clone(&state);
        let worker = thread::Builder::new()
            .name("routing-runtime".into())
            .spawn(move || run(inbox, shared, publish))
            .expect("the routing runtime could not be started");
        Self {
            commands,
            state,
            sent: Configuration::default(),
            worker: Some(worker),
            stopping: false,
        }
    }

    pub fn configure(&mut self, model: &model::Model) {
        let desired = Configuration {
            profiles: model.profiles.clone(),
            devices: model.devices.clone(),
        };
        if !self.stopping
            && desired != self.sent
            && self
                .commands
                .send(Command::Configure(desired.clone()))
                .is_ok()
        {
            self.sent = desired;
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        self.state.lock().unwrap().clone()
    }

    pub fn stop(&mut self) {
        if !self.stopping {
            self.stopping = true;
            let _ = self.commands.send(Command::Stop);
        }
    }

    pub fn stopped(&self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.stop();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn run(inbox: Receiver<Command>, shared: Arc<Mutex<Snapshot>>, publish: bool) {
    let mut driver = publish.then(Driver::new);
    let mut desired = Configuration::default();
    let mut engines: BTreeMap<RunKey, Running> = BTreeMap::new();
    'running: loop {
        match inbox.recv_timeout(Duration::from_millis(33)) {
            Ok(Command::Configure(next)) => desired = next,
            Ok(Command::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        while let Ok(command) = inbox.try_recv() {
            match command {
                Command::Configure(next) => desired = next,
                Command::Stop => break 'running,
            }
        }
        if let Some(driver) = &mut driver {
            driver.update(&desired.devices);
        }
        engines.retain(|key, _| {
            desired
                .profiles
                .iter()
                .any(|p| p.enabled && RunKey::of(p) == *key)
        });
        for profile in desired.profiles.iter().filter(|p| p.enabled) {
            let device = driver.as_ref().and_then(|d| {
                desired
                    .devices
                    .iter()
                    .find(|v| Some(v.id) == profile.device_id && d.active_format_matches(v))
            });
            let plan = profile.plan(device);
            let key = RunKey::of(profile);
            if plan.sources.iter().all(Option::is_none) && plan.outputs.iter().all(Option::is_none)
            {
                engines.remove(&key);
                continue;
            }
            let running = engines.entry(key).or_insert_with(|| Running {
                engine: audio::Engine::new(),
                plan: audio::Plan::default(),
            });
            if running.plan != plan {
                running.engine.configure(plan.clone());
                running.plan = plan;
            }
        }
        let state = Snapshot {
            profiles: engines
                .values()
                .map(|r| (r.plan.graph.scope, r.engine.snapshot()))
                .collect(),
            devices: desired
                .devices
                .iter()
                .map(|device| {
                    let status = driver.as_ref().map_or_else(
                        || {
                            if device.enabled {
                                Status::Unavailable
                            } else {
                                Status::Disabled
                            }
                        },
                        |d| d.status_for(device),
                    );
                    (device.id, status)
                })
                .collect(),
            adjustable_format: driver.as_ref().is_some_and(|d| d.adjustable_format),
        };
        *shared.lock().unwrap() = state;
    }
    // Signal every mixer first, then wait for all stream owners and the last
    // driver request before the desktop is allowed to exit.
    for running in engines.values() {
        running.engine.shutdown();
    }
    engines.clear();
    drop(driver.take());
    *shared.lock().unwrap() = Snapshot::default();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn until(mut ready: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !ready() {
            assert!(
                Instant::now() < deadline,
                "runtime did not reach the expected state"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn routing_advances_without_ui_frames_and_shutdown_joins_its_owners() {
        let mut model = model::Model::new();
        model.add_source(
            &audio::DeviceInfo {
                id: "cuttlefish.test.missing-device".into(),
                name: "Test input".into(),
                channels: 2,
                is_default: false,
                sample_rate: 48_000,
            },
            true,
        );
        model.set_running(true);
        let id = model.id;
        let mut runtime = Service::new(false);
        runtime.configure(&model);
        until(|| {
            runtime
                .snapshot()
                .profiles
                .get(&id)
                .is_some_and(|s| s.telemetry.frames > 0)
        });
        let first = runtime.snapshot().profiles[&id].telemetry.frames;
        // No rendering and no configure call while the background owner advances.
        until(|| runtime.snapshot().profiles[&id].telemetry.frames > first + 1_000);
        runtime.stop();
        until(|| runtime.stopped());
        assert!(runtime.snapshot().profiles.is_empty());
        runtime.configure(&model);
        assert!(
            runtime.snapshot().profiles.is_empty(),
            "a stopped runtime must not reopen devices"
        );
    }
}
