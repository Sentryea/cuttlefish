//! Owns routing and device synchronization independently of window painting.

use crate::{audio, model, virtual_audio};
use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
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
    #[cfg(windows)]
    bridge: virtual_audio::BridgeAccess,
    #[cfg(windows)]
    withdrawing: Vec<u64>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Driver {
    fn new() -> Self {
        let (request, requests) = mpsc::channel::<Manifest>();
        let (results, response) = mpsc::channel();
        #[cfg(windows)]
        let bridge = virtual_audio::BridgeAccess::default();
        #[cfg(windows)]
        let mut publisher = virtual_audio::Publisher::new(bridge.clone());
        let worker = std::thread::spawn(move || {
            #[cfg(target_os = "linux")]
            let mut publisher = virtual_audio::Publisher::default();
            for manifest in requests {
                #[cfg(windows)]
                let report = publisher.sync_report(&manifest);
                #[cfg(target_os = "linux")]
                let report = publisher.sync_configured(&manifest, crate::config::directory().and_then(|dir|
                    crate::publishing::enabled(&dir).map_err(|error| error.to_string())));
                #[cfg(not(any(target_os = "linux", windows)))]
                let report = virtual_audio::sync_report(&manifest);
                if results.send((manifest, report)).is_err() {
                    break;
                }
            }
            #[cfg(windows)]
            publisher.shutdown();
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
            #[cfg(windows)]
            bridge,
            #[cfg(windows)]
            withdrawing: Vec::new(),
        }
    }

    fn configure(&mut self, devices: &[model::VirtualDevice]) {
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
    }

    fn update(&mut self) -> bool {
        let mut publication_changed = false;
        while let Ok((manifest, report)) = self.response.try_recv() {
            self.pending = false;
            if manifest != self.desired {
                let previous = self.published.len();
                self.published.retain(|device| {
                    self.desired.contains(device) && manifest.contains(device)
                        && report.status == Status::Ready
                        && !report.errors.iter().any(|(id, _)| *id == device.id)
                        && {
                            #[cfg(windows)]
                            { !report.checking.contains(&device.id) }
                            #[cfg(not(windows))]
                            { true }
                        }
                });
                publication_changed |= self.published.len() != previous;
                self.retry_at = Instant::now();
                continue;
            }
            self.adjustable_format = report.adjustable_format;
            self.status = report.status;
            let errors: BTreeMap<_, _> = report.errors.into_iter().collect();
            #[cfg(windows)]
            {
                self.withdrawing = report.checking.iter().copied()
                    .filter(|id| !manifest.iter().any(|device| device.id == *id)).collect();
            }
            if self.status == Status::Ready {
                let published: Manifest = manifest
                    .iter()
                    .filter(|device| {
                        #[cfg(windows)]
                        if report.checking.contains(&device.id) { return false; }
                        !errors.contains_key(&device.id)
                    })
                    .cloned()
                    .collect();
                publication_changed |= published != self.published;
                self.published = published;
                #[cfg(windows)]
                if !report.checking.is_empty() {
                    self.retry_at = self.retry_at.min(Instant::now() + Duration::from_millis(125));
                }
            } else if cfg!(any(windows, target_os = "linux")) || self.status == Status::Unavailable {
                publication_changed |= !self.published.is_empty();
                self.published.clear();
            }
            self.errors = errors;
        }
        if !self.pending && Instant::now() >= self.retry_at {
            self.pending = self
                .request
                .as_ref()
                .is_some_and(|tx| tx.send(self.desired.clone()).is_ok());
            self.retry_at = Instant::now() + Duration::from_secs(4);
        }
        publication_changed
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
            #[cfg(windows)]
            {
                if let Some(error) = self.errors.get(&device.id) {
                    return Status::Failed(error.clone());
                }
                if self.withdrawing.contains(&device.id) {
                    return Status::Checking;
                }
            }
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
    modules: crate::control::settings::BuiltinModules,
}

#[derive(Clone, Default)]
pub struct Snapshot {
    pub profiles: BTreeMap<u64, audio::Shared>,
    pub last_runs: BTreeMap<u64, audio::RunSummary>,
    pub runtimes: BTreeMap<u64, ProfileRuntime>,
    pub devices: Vec<(u64, Status)>,
    pub adjustable_format: bool,
    #[cfg(windows)]
    pub driver_status: Option<Status>,
}

/// One enabled lifetime, independent of device and mixer reconstruction.
#[derive(Clone, Debug, serde::Serialize)]
pub struct ProfileRuntime {
    pub started_at_ms: u64,
    pub elapsed_ms: u64,
}

struct Started {
    wall_ms: u64,
    monotonic: Instant,
}

fn configure_clocks(clocks: &mut BTreeMap<u64, Started>, next: &Configuration) {
    clocks.retain(|id, _| next.profiles.iter().any(|p| p.id == *id && p.enabled));
    for profile in next.profiles.iter().filter(|p| p.enabled) {
        clocks.entry(profile.id).or_insert_with(|| Started {
            wall_ms: SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
                .as_millis().min(u128::from(u64::MAX)) as u64,
            monotonic: Instant::now(),
        });
    }
}

enum Command {
    Configure(Configuration),
    Stop,
}

struct Running {
    rate: u32,
    engine: audio::Engine,
    plan: audio::Plan,
}

impl Running {
    fn snapshot(&self, _driver: Option<&Driver>) -> audio::Shared {
        #[cfg(not(windows))]
        { self.engine.snapshot() }
        #[cfg(windows)]
        {
            let mut audio = self.engine.snapshot();
            if let Some(driver) = _driver {
                for (streams, input) in [(&mut audio.sources, true), (&mut audio.monitors, false)] {
                    for info in streams {
                        if let Some(audio::Target::Virtual { id, channels, format }) = &info.target {
                            info.usb = driver.bridge.stats(*id, *channels, *format)
                                .map(|stats| if input { stats.playback } else { stats.capture })
                                .filter(|direction| direction.subscribed);
                        }
                    }
                }
            }
            audio
        }
    }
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

    #[cfg(test)]
    pub fn configure(&mut self, model: &model::Model) {
        self.configure_with_modules(model, &crate::control::settings::BuiltinModules::default());
    }

    pub fn configure_with_modules(
        &mut self,
        model: &model::Model,
        modules: &crate::control::settings::BuiltinModules,
    ) {
        let desired = Configuration {
            profiles: model.profiles.clone(),
            devices: model.devices.clone(),
            modules: modules.clone(),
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
    let mut driver: Option<Driver> = None;
    let mut desired = Configuration::default();
    let mut engines: BTreeMap<RunKey, Running> = BTreeMap::new();
    let mut clocks = BTreeMap::new();
    let mut last_runs = BTreeMap::new();
    let mut configured = false;
    'running: loop {
        let mut changed = false;
        let mut apply = |next: Configuration| {
            configured = true;
            configure_clocks(&mut clocks, &next);
            last_runs.retain(|id, _| next.profiles.iter().any(|profile| profile.id == *id && !profile.enabled));
            engines.retain(|_, running| {
                let id = running.plan.graph.scope;
                let Some(profile) = next.profiles.iter().find(|profile| profile.id == id) else { return false };
                if !profile.enabled {
                    last_runs.insert(id, running.snapshot(driver.as_ref()).summary());
                }
                profile.enabled
            });
            desired = next;
            changed = true;
        };
        match inbox.recv_timeout(Duration::from_millis(33)) {
            Ok(Command::Configure(next)) => apply(next),
            Ok(Command::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        while let Ok(command) = inbox.try_recv() {
            match command {
                Command::Configure(next) => {
                    // Do not coalesce away a stop/start between two audio ticks.
                    apply(next);
                }
                Command::Stop => break 'running,
            }
        }
        if configured {
            let want_driver = publish && desired.modules.virtual_devices;
            if want_driver && driver.is_none() {
                driver = Some(Driver::new());
                changed = true;
            } else if !want_driver && driver.is_some() {
                drop(driver.take());
                changed = true;
            }
        }
        if let Some(driver) = &mut driver {
            if changed { driver.configure(&desired.devices); }
            changed |= driver.update();
        }
        if changed {
            reconcile(&desired, driver.as_ref(), &mut engines);
        }
        let state = Snapshot {
            last_runs: last_runs.clone(),
            runtimes: clocks.iter().map(|(&id, started)| (id, ProfileRuntime {
                started_at_ms: started.wall_ms,
                elapsed_ms: started.monotonic.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
            })).collect(),
            profiles: engines
                .values()
                .map(|running| (running.plan.graph.scope, running.snapshot(driver.as_ref())))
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
            #[cfg(windows)]
            driver_status: driver.as_ref().map(|driver| driver.status.clone()),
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

fn reconcile(desired: &Configuration, driver: Option<&Driver>, engines: &mut BTreeMap<RunKey, Running>) {
    engines.retain(|key, _| {
        desired
            .profiles
            .iter()
            .any(|p| p.enabled && RunKey::of(p) == *key)
    });
    for profile in desired.profiles.iter().filter(|p| p.enabled) {
        let plan = profile.plan_with_modules(
            |id| {
                let d = driver?;
                desired.devices.iter().find(|v| v.id == id && d.active_format_matches(v))
            },
            &desired.modules,
        );
        let key = RunKey::of(profile);
        if plan.sources.iter().all(Option::is_none) && plan.outputs.iter().all(Option::is_none)
        {
            engines.remove(&key);
            continue;
        }
        if engines.get(&key).is_some_and(|r| r.rate != profile.sample_rate) { engines.remove(&key); }
        let running = engines.entry(key).or_insert_with(|| Running {
            engine: audio::Engine::at_rate(
                profile.sample_rate,
                #[cfg(windows)]
                driver.map(|driver| driver.bridge.clone()),
            ),
            rate: profile.sample_rate,
            plan: audio::Plan::default(),
        });
        if running.plan != plan {
            running.engine.configure(plan.clone());
            running.plan = plan;
        }
    }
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
    fn empty_profiles_have_a_clock_that_survives_edits_and_rate_reconfiguration() {
        let mut model = model::Model::new();
        let id = model.id;
        let mut runtime = Service::new(false);
        model.set_running(true);
        runtime.configure(&model);
        until(|| runtime.snapshot().runtimes.contains_key(&id));
        let start = runtime.snapshot().runtimes[&id].started_at_ms;
        assert!(start > 1_700_000_000_000);
        assert!(runtime.snapshot().profiles.is_empty(), "an empty canvas opens no stream");
        until(|| runtime.snapshot().runtimes[&id].elapsed_ms >= 30);
        let elapsed = runtime.snapshot().runtimes[&id].elapsed_ms;
        model.name = "Renamed while running".into();
        model.sample_rate = 96_000;
        runtime.configure(&model);
        until(|| runtime.snapshot().runtimes[&id].elapsed_ms > elapsed);
        assert_eq!(runtime.snapshot().runtimes[&id].started_at_ms, start);

        // Exercise two queued configurations without waiting for the stop tick.
        model.set_running(false);
        runtime.configure(&model);
        model.set_running(true);
        runtime.configure(&model);
        until(|| {
            runtime
                .snapshot()
                .runtimes
                .get(&id)
                .is_some_and(|clock| clock.started_at_ms > start)
        });
        model.set_running(false);
        runtime.configure(&model);
        until(|| !runtime.snapshot().runtimes.contains_key(&id));
    }

    #[test]
    fn device_exclusive_profiles_each_own_their_enabled_lifetime() {
        let mut model = model::Model::new();
        model.add_io(model::DeviceSlot::Output, Some(&model.devices[0].io_uid()), &[]).unwrap();
        model.set_running(true);
        let first = model.id;
        let mut clocks = BTreeMap::new();
        let config = |model: &model::Model| Configuration {
            profiles: model.profiles.clone(),
            devices: model.devices.clone(),
            modules: Default::default(),
        };
        configure_clocks(&mut clocks, &config(&model));
        clocks.get_mut(&first).unwrap().wall_ms = 1;
        clocks.get_mut(&first).unwrap().monotonic = Instant::now() - Duration::from_secs(100);
        assert!(model.add_profile(false));
        model.add_io(model::DeviceSlot::Output, Some(&model.devices[0].io_uid()), &[]).unwrap();
        model.set_running(true);
        let second = model.id;
        configure_clocks(&mut clocks, &config(&model));
        assert_eq!(clocks.len(), 1);
        assert!(clocks.contains_key(&second));
        model.select_profile(0);
        model.set_running(true);
        configure_clocks(&mut clocks, &config(&model));
        assert_eq!(clocks.len(), 1);
        assert!(clocks[&first].wall_ms > 1);
        assert!(clocks[&first].monotonic.elapsed() < Duration::from_secs(1));
        assert!(!clocks.contains_key(&second));
    }

    #[test]
    fn stale_publication_cannot_revive_the_old_format_or_delay_the_correct_manifest() {
        let (send, response) = mpsc::channel();
        let (request, receive) = mpsc::channel();
        let original = manifest_entry(&model::Model::new().devices[0]);
        let mut latest = original.clone();
        latest.name.push_str(" latest");
        let mut driver = Driver {
            request: Some(request), response, desired: vec![latest.clone()],
            published: vec![original.clone()], pending: true,
            retry_at: Instant::now() + Duration::from_secs(4),
            status: Status::Checking, errors: BTreeMap::new(), adjustable_format: false,
            #[cfg(windows)]
            bridge: virtual_audio::BridgeAccess::default(),
            #[cfg(windows)]
            withdrawing: vec![],
            worker: None,
        };
        let ready = SyncReport {
            status: Status::Ready, errors: vec![], adjustable_format: true,
            #[cfg(windows)]
            checking: vec![],
        };
        send.send((vec![original], ready.clone())).unwrap();
        assert!(driver.update());
        assert!(driver.published.is_empty());
        assert_eq!(driver.status, Status::Checking);
        assert_eq!(receive.try_recv().unwrap(), vec![latest.clone()]);
        send.send((vec![latest.clone()], ready.clone())).unwrap();
        assert!(driver.update());
        assert_eq!(driver.published, vec![latest.clone()]);
        send.send((vec![latest], ready)).unwrap();
        assert!(!driver.update());
        assert!(!driver.update());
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
        model.set_running(false);
        runtime.configure(&model);
        until(|| runtime.snapshot().last_runs.contains_key(&id));
        assert!(runtime.snapshot().last_runs[&id].clock.started());
        assert!(runtime.snapshot().profiles.is_empty());
        model.set_running(true);
        runtime.configure(&model);
        until(|| runtime.snapshot().profiles.contains_key(&id));
        assert!(runtime.snapshot().last_runs.is_empty());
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
