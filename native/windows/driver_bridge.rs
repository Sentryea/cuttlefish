//! One timed PCM exchange per published logical device, shared by its graph streams.

use super::super::Frames;
use super::{Device, Format, Lease};
use cuttlefish_uac2::BridgeStats;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

fn block_period(format: Format) -> Duration {
    Duration::from_nanos(
        (u64::from(format.buffer_frames) * 1_000_000_000).div_ceil(u64::from(format.sample_rate)),
    )
}

// Keep at most three due deadlines after this exchange, within the four-block ring.
fn bound_deadline(next: Instant, now: Instant, period: Duration) -> Instant {
    let catch_up = period.saturating_mul(2);
    if now.saturating_duration_since(next) > catch_up {
        now - catch_up
    } else {
        next
    }
}

struct Listener {
    input: bool,
    callback: Mutex<Option<Box<Frames>>>,
}

impl Listener {
    fn frames(&self, input: Option<&[f32]>, output: Option<&mut [f32]>) {
        if let Some(callback) = &mut *self.callback.lock().unwrap() {
            callback(input, output);
        }
    }
}

#[derive(Default)]
struct WorkerState {
    listeners: Mutex<Vec<Arc<Listener>>>,
    stopping: AtomicBool,
    failure: OnceLock<String>,
}

struct Worker {
    state: Arc<WorkerState>,
    thread: JoinHandle<()>,
}

impl Worker {
    fn stop(self) {
        self.state.stopping.store(true, Ordering::Relaxed);
        let _ = self.thread.join();
    }
}

struct Slot {
    active: bool,
    worker: Option<Worker>,
}

pub(super) struct Exchange {
    pub before: Option<BridgeStats>,
    pub late: bool,
    pub catch_up: bool,
}

pub(super) trait Transport: Send + Sync {
    fn available(&self) -> bool;
    fn subscriptions(&self, _playback: bool, _capture: bool) {}
    fn stats(&self) -> Option<BridgeStats> { None }
    fn transfer(
        &self,
        id: u64,
        read: bool,
        write: Option<&[f32]>,
        input: &mut [f32],
        exchange: Exchange,
    ) -> Result<(), String>;
}

impl Transport for Lease {
    fn available(&self) -> bool {
        self.failure.get().is_none()
    }

    fn transfer(
        &self,
        id: u64,
        read: bool,
        write: Option<&[f32]>,
        input: &mut [f32],
        _: Exchange,
    ) -> Result<(), String> {
        self.exchange(id, read, write, input)
    }
}

pub(super) struct Endpoint {
    id: u64,
    channels: usize,
    format: Format,
    transport: Weak<dyn Transport>,
    slot: Mutex<Slot>,
}

impl Endpoint {
    pub(super) fn new(device: &Device, transport: Weak<dyn Transport>) -> Self {
        Self {
            id: device.id,
            channels: device.channels,
            format: device.format,
            transport,
            slot: Mutex::new(Slot {
                active: true,
                worker: None,
            }),
        }
    }

    pub(super) fn matches_format(&self, channels: usize, format: Format) -> bool {
        self.channels == channels && self.format == format
    }

    pub(super) fn stats(&self) -> Option<BridgeStats> {
        self.transport.upgrade()?.stats()
    }

    pub(super) fn subscribe(
        self: &Arc<Self>,
        input: bool,
        callback: Box<Frames>,
    ) -> Result<Stream, String> {
        let mut slot = self.slot.lock().unwrap();
        if !slot.active
            || self
                .transport
                .upgrade()
                .is_none_or(|transport| !transport.available())
        {
            return Err("此 Windows 虚拟设备已断开。".into());
        }
        let listener = Arc::new(Listener {
            input,
            callback: Mutex::new(Some(callback)),
        });
        if slot.worker.as_ref().is_some_and(|worker| {
            worker.state.failure.get().is_some() || worker.thread.is_finished()
        }) {
            slot.worker.take().unwrap().stop();
        }
        let worker = match &mut slot.worker {
            Some(worker) => {
                worker
                    .state
                    .listeners
                    .lock()
                    .unwrap()
                    .push(Arc::clone(&listener));
                worker
            }
            vacant => {
                let state = Arc::new(WorkerState::default());
                state.listeners.lock().unwrap().push(Arc::clone(&listener));
                let (id, transport, run) = (self.id, self.transport.clone(), Arc::clone(&state));
                let (channels, format) = (self.channels, self.format);
                let thread = thread::Builder::new()
                    .name(format!("windows-virtual-{id}"))
                    .spawn(move || run_worker(id, channels, format, &transport, &run))
                    .map_err(|error| format!("无法启动 Windows 虚拟设备音频线程。{error}"))?;
                vacant.insert(Worker { state, thread })
            }
        };
        Ok(Stream {
            endpoint: Arc::clone(self),
            state: Arc::clone(&worker.state),
            listener,
        })
    }

    pub(super) fn retire(&self) {
        let mut slot = self.slot.lock().unwrap();
        slot.active = false;
        if let Some(worker) = slot.worker.take() {
            let _ = worker
                .state
                .failure
                .set("此 Windows 虚拟设备已断开。".into());
            worker.stop();
        }
    }
}

pub struct Stream {
    endpoint: Arc<Endpoint>,
    state: Arc<WorkerState>,
    listener: Arc<Listener>,
}

impl Stream {
    pub(in super::super) fn error(&self) -> Option<String> {
        self.state.failure.get().cloned()
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // Wait for this listener's callback to finish. Other listeners still own their streams.
        self.listener.callback.lock().unwrap().take();
        let mut slot = self.endpoint.slot.lock().unwrap();
        let empty = {
            let mut listeners = self.state.listeners.lock().unwrap();
            listeners.retain(|listener| !Arc::ptr_eq(listener, &self.listener));
            listeners.is_empty()
        };
        if empty
            && slot
                .worker
                .as_ref()
                .is_some_and(|worker| Arc::ptr_eq(&worker.state, &self.state))
        {
            slot.worker.take().unwrap().stop();
        }
    }
}

fn run_worker(
    id: u64,
    channels: usize,
    format: Format,
    transport: &Weak<dyn Transport>,
    state: &WorkerState,
) {
    let samples = channels * format.buffer_frames as usize;
    let period = block_period(format);
    let mut deadline = Instant::now();
    let mut subscriptions = None;
    let mut catch_up = false;
    let mut listeners = Vec::new();
    let (mut mixed, mut scratch, mut captured) = (vec![0.; samples], vec![0.; samples], vec![0.; samples]);
    #[cfg(test)]
    let (mut first, mut last, mut count, mut max_work, mut max_gap, mut clamps) = (
        deadline,
        deadline,
        0_u64,
        Duration::ZERO,
        Duration::ZERO,
        0_u64,
    );
    loop {
        let delay = deadline.saturating_duration_since(Instant::now());
        if !delay.is_zero() {
            // On supported Windows std::thread::sleep uses a high-resolution timer.
            thread::sleep(delay);
        }
        if state.stopping.load(Ordering::Relaxed) {
            break;
        }
        // The control and listener-list locks are never held while invoking a graph callback.
        listeners.clear();
        listeners.extend(state.listeners.lock().unwrap().iter().cloned());
        if listeners.is_empty() {
            break;
        }
        let work_start = Instant::now();
        let read = listeners.iter().any(|listener| listener.input);
        let write = listeners.iter().any(|listener| !listener.input);
        let Some(link) = transport.upgrade() else {
            let _ = state.failure.set("Windows 虚拟驱动连接已关闭。".to_owned());
            break;
        };
        if subscriptions != Some((read, write)) {
            link.subscriptions(read, write);
            subscriptions = Some((read, write));
        }
        let before = link.stats();
        if catch_up && before.is_some_and(|stats| stats.catch_up_frames() < format.buffer_frames as usize) {
            let missed = work_start.saturating_duration_since(deadline).as_nanos() / period.as_nanos();
            deadline += period * (missed as u32 + 1);
            catch_up = false;
            continue;
        }
        let exchange = Exchange {
            before,
            late: work_start.saturating_duration_since(deadline) >= period,
            catch_up,
        };
        mixed.fill(0.0);
        for listener in listeners.iter().filter(|listener| !listener.input) {
            scratch.fill(0.0);
            listener.frames(None, Some(&mut scratch));
            for (sum, &sample) in mixed.iter_mut().zip(&scratch) {
                *sum += sample;
            }
        }
        let result = link.transfer(id, read, write.then_some(mixed.as_slice()), &mut captured, exchange);
        if let Err(error) = result {
            let _ = state.failure.set(error);
            break;
        }
        for listener in listeners.iter().filter(|listener| listener.input) {
            listener.frames(Some(&captured), None);
        }
        let now = Instant::now();
        let next = deadline + period;
        deadline = bound_deadline(next, now, period);
        catch_up = deadline <= now;
        #[cfg(test)]
        {
            if count == 0 {
                first = work_start;
            } else {
                max_gap = max_gap.max(work_start - last);
            }
            last = work_start;
            count += 1;
            max_work = max_work.max(now - work_start);
            clamps += u64::from(deadline != next);
        }
    }
    if let Some(link) = transport.upgrade() {
        link.subscriptions(false, false);
    }
    #[cfg(test)]
    if count > 1 {
        let rate = ((count - 1) * u64::from(format.buffer_frames)) as f64 / (last - first).as_secs_f64();
        eprintln!("bridge {id}: {count} exchanges, {rate:.1} frames/s, max callback and exchange {max_work:?}, max gap {max_gap:?}, {clamps} deadline clamps");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_bridge_delays_recover_at_the_original_cadence() {
        let period = block_period(Format { buffer_frames: 128, ..Format::default() });
        assert_eq!(period, Duration::from_nanos(2_666_667));
        let first = Instant::now();
        let now = first + period.saturating_mul(2);
        let next = bound_deadline(first + period, now, period);
        assert_eq!(next, first + period);
        let next = bound_deadline(next + period, now, period);
        assert_eq!(next, now);
        assert_eq!(bound_deadline(next + period, now, period), now + period);
    }

    #[test]
    fn a_bridge_stall_carries_at_most_three_pending_exchanges() {
        let period = block_period(Format::default());
        let first = Instant::now();
        let now = first + Duration::from_secs(1);
        let mut next = bound_deadline(first + period, now, period);
        let mut due = 0;
        while next <= now {
            due += 1;
            next = bound_deadline(next + period, now, period);
        }
        assert_eq!(due, 3);
        assert_eq!(next, now + period);
    }
}
