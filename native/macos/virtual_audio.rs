use super::{Application, Device, Format, Status, SyncReport};
use cpal::traits::{DeviceTrait, HostTrait};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::ptr::NonNull;
use std::time::Duration;

const DEVICE_PREFIX: &str = "io.soundrouter.device.";
const DIAGNOSTIC_SIZE: usize = 384;
type Callback = unsafe extern "C" fn(*mut c_void, *const f32, *mut f32, u32);
type AppCallback = unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char, *const c_char);

extern "C" {
    fn sr_input_permission() -> c_int;
    fn sr_driver_format_version() -> c_int;
    fn sr_publish(ids: *const u64, names: *const *const c_char, channels: *const u32, formats: *const Format, count: usize) -> i32;
    fn sr_configure_device(id: u64, channels: u32, format: Format, error: *mut c_char, capacity: usize) -> i32;
    fn sr_open_engine(id: u64, is_input: c_int, channels: u32, format: Format, callback: Callback, user: *mut c_void, handle: *mut *mut c_void, error: *mut c_char, capacity: usize) -> i32;
    fn sr_open_application(bundle_id: *const c_char, callback: Callback, user: *mut c_void, handle: *mut *mut c_void, sample_rate: *mut u32) -> i32;
    fn sr_system_capture_available() -> c_int;
    fn sr_open_system(callback: Callback, user: *mut c_void, handle: *mut *mut c_void, sample_rate: *mut u32) -> i32;
    fn sr_close(handle: *mut c_void);
    fn sr_device_volume(uid:*const c_char, input:c_int, requested:*const f32, actual:*mut f32, writable:*mut c_int) -> i32;
    fn sr_list_apps(visit: AppCallback, user: *mut c_void);
}

pub fn system_capture_available() -> bool { unsafe { sr_system_capture_available() != 0 } }

pub fn input_permission(is_input: bool) -> Result<(), String> {
    match unsafe { sr_input_permission() } {
        1 => Ok(()),
        0 => Err("正在等待 macOS 麦克风授权；允许后将自动连接输入。".into()),
        _ if !is_input => Ok(()), // An answered denial only restricts capture.
        _ => Err("麦克风访问受限。请在系统设置 → 隐私与安全性 → 麦克风中允许 cuttlefish。".into()),
    }
}

fn format_error(format: Format) -> Option<String> {
    (!format.valid()).then(|| format!(
        "Unsupported virtual format: {} Hz, {} frames. Choose 44100/48000/96000 Hz and 128/256/512/1024 frames.",
        format.sample_rate, format.buffer_frames,
    ))
}

fn publishable(device: &Device, configurable: bool) -> Result<CString, String> {
    if let Some(error) = format_error(device.format) {
        return Err(error);
    }
    if !configurable && device.format != Format::default() {
        return Err(format!(
            "The installed virtual audio driver supports 48000 Hz and 512 frames. Update the driver to use {} Hz and {} frames.",
            device.format.sample_rate, device.format.buffer_frames,
        ));
    }
    if device.id == 0 || !(1..=32).contains(&device.channels) {
        return Err(format!("Invalid device ID {} or channel count {}.", device.id, device.channels));
    }
    CString::new(device.name.as_str()).map_err(|_| "Device name contains a null character.".to_owned())
}

#[cfg(test)]
#[test]
fn legacy_driver_accepts_the_default_device_only() {
    let mut device = Device { id: 1, name: "Studio".to_owned(), channels: 2, format: Format::default() };
    assert!(publishable(&device, false).is_ok());
    device.format = Format { sample_rate: 44_100, buffer_frames: 128 };
    assert!(publishable(&device, false).unwrap_err().contains("48000 Hz and 512 frames"));
    assert!(publishable(&device, true).is_ok());
    device.format.buffer_frames = 129;
    assert!(publishable(&device, true).unwrap_err().contains("44100 Hz, 129 frames"));
}

fn device_error(device: &Device, error: String) -> (u64, String) {
    (device.id, format!("{}: {error}", device.name))
}

pub fn sync_report(devices: &[Device]) -> SyncReport {
    let version = unsafe { sr_driver_format_version() };
    let adjustable_format = version >= 2;
    if version == 0 {
        return SyncReport { status: Status::Unavailable, errors: Vec::new(), adjustable_format };
    }
    let mut requested_names = Vec::new();
    let mut errors = Vec::new();
    for device in devices {
        match publishable(device, adjustable_format) {
            Ok(name) => requested_names.push(Some(name)),
            Err(error) => {
                errors.push(device_error(device, error));
                requested_names.push(None);
            }
        }
    }
    let ids: Vec<_> = devices.iter().map(|device| device.id).collect();
    let names: Vec<_> = requested_names.iter().map(|name| {
        name.as_ref().map_or(std::ptr::null(), |name| name.as_ptr())
    }).collect();
    let channels: Vec<_> = devices.iter().map(|device| device.channels as u32).collect();
    let formats: Vec<_> = devices.iter().map(|device| device.format).collect();
    let code = unsafe { sr_publish(ids.as_ptr(), names.as_ptr(), channels.as_ptr(), formats.as_ptr(), ids.len()) };
    if code != 0 {
        let status = Status::Failed(format!("Core Audio could not register the devices ({code})."));
        return SyncReport { status, errors, adjustable_format };
    }

    // The manifest write and the public device list arrive separately.
    // A pending endpoint does not delay writing buffers on the others.
    let mut pending: Vec<_> = devices.iter().zip(&requested_names)
        .filter_map(|(device, name)| name.as_ref().map(|_| (device, String::new())))
        .collect();
    let mut topology_error = None;
    for attempt in 0..6 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(100));
        }
        let visible = match public_devices() {
            Ok(visible) => visible,
            Err(error) => {
                topology_error = Some(error);
                continue;
            }
        };
        topology_error = visible.iter().find(|(id, _)| !ids.contains(id)).map(|(id, _)| {
            format!("Core Audio still lists virtual device {id} after its removal.")
        });
        pending.retain_mut(|(device, last_error)| {
            match visible.iter().find(|(id, _)| *id == device.id) {
                Some((_, Some(name))) if name == &device.name => {}
                Some((_, Some(name))) => {
                    *last_error = format!("Core Audio still lists this device as {name:?}.");
                    return true;
                }
                Some((_, None)) => {
                    *last_error = "The public device name could not be read from Core Audio.".to_owned();
                    return true;
                }
                None => {
                    *last_error = "The public device has not appeared in Core Audio.".to_owned();
                    return true;
                }
            }
            let mut diagnostic = [0; DIAGNOSTIC_SIZE];
            let code = unsafe { sr_configure_device(device.id, device.channels as u32, device.format,
                diagnostic.as_mut_ptr(), diagnostic.len()) };
            if code == 0 {
                return false;
            }
            let detail = diagnostic_message(&diagnostic, code);
            if retryable(code) {
                *last_error = detail;
                return true;
            }
            errors.push(device_error(device, detail));
            false
        });
        if pending.is_empty() && topology_error.is_none() {
            break;
        }
    }
    let status = if let Some(error) = topology_error {
        Status::Failed(error)
    } else {
        errors.extend(pending.into_iter().map(|(device, error)| device_error(device, error)));
        Status::Ready
    };
    SyncReport { status, errors, adjustable_format }
}

fn retryable(code: i32) -> bool {
    matches!(&code.to_be_bytes(), b"nrdy" | b"!obj" | b"!dev" | b"!str")
}

fn diagnostic_message(diagnostic: &[c_char; DIAGNOSTIC_SIZE], code: i32) -> String {
    // The buffer starts zeroed and the native bridge writes a terminated string.
    let detail = unsafe { CStr::from_ptr(diagnostic.as_ptr()) }.to_string_lossy();
    if detail.is_empty() { format!("Core Audio error {code}.") } else { detail.into_owned() }
}

fn public_devices() -> Result<Vec<(u64, Option<String>)>, String> {
    let host = cpal::default_host();
    let devices = host.devices().map_err(|error| format!("Core Audio could not list devices ({error})."))?;
    Ok(devices.filter_map(|device| {
        let id = device.id().ok()?.id().strip_prefix(DEVICE_PREFIX)?.parse().ok()?;
        let name = device.description().ok().map(|description| description.name().to_owned());
        Some((id, name))
    }).collect())
}

pub fn device_volume(uid:&str, input:bool, request:Option<f32>) -> Result<Option<(f32,bool)>,String> {
    let parsed=uid.parse::<cpal::DeviceId>().map_err(|_|"设备 ID 无效。")?;
    let uid=CString::new(parsed.id()).map_err(|e|e.to_string())?;
    let mut actual=0.; let mut writable=0;
    let code=unsafe { sr_device_volume(uid.as_ptr(),input.into(),request.as_ref().map_or(std::ptr::null(), |v|v),&mut actual,&mut writable) };
    if code==0 { Ok(Some((actual, writable!=0))) } else if request.is_none() { Ok(None) } else { Err(format!("设备音量未改变（Core Audio {code}）。")) }
}

pub fn applications() -> Vec<Application> {
    unsafe extern "C" fn insert(user: *mut c_void, id: *const c_char, name: *const c_char, icon: *const c_char) {
        // The C function visits the available apps before returning. It owns the strings.
        let applications = unsafe { &mut *user.cast::<Vec<Application>>() };
        let id = unsafe { CStr::from_ptr(id) }.to_string_lossy().into_owned();
        let name = unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned();
        let icon = (!icon.is_null()).then(|| unsafe { CStr::from_ptr(icon) }.to_string_lossy().into_owned());
        applications.push(Application { id, name, icon });
    }
    let mut applications = Vec::<Application>::new();
    unsafe { sr_list_apps(insert, (&mut applications as *mut Vec<Application>).cast()) };
    applications.sort_by(|a, b| a.name.cmp(&b.name));
    applications
}

type Frames = dyn FnMut(Option<&[f32]>, Option<&mut [f32]>) + Send;

struct Context {
    channels: usize,
    callback: Box<Frames>,
}

pub struct Stream {
    handle: NonNull<c_void>,
    _context: Box<Context>,
}

unsafe extern "C" fn frames(user: *mut c_void, input: *const f32, output: *mut f32, count: u32) {
    // One IOProc owns the callback context. sr_close waits for that IOProc to stop.
    let context = unsafe { &mut *user.cast::<Context>() };
    let len = count as usize * context.channels;
    let input = (!input.is_null()).then(|| unsafe { std::slice::from_raw_parts(input, len) });
    let output = (!output.is_null()).then(|| unsafe { std::slice::from_raw_parts_mut(output, len) });
    (context.callback)(input, output);
}

impl Stream {
    pub fn bridge(id: u64, input: bool, channels: usize, format: Format,
                  on_frames: impl FnMut(Option<&[f32]>, Option<&mut [f32]>) + Send + 'static) -> Result<Self, String> {
        if let Some(error) = format_error(format) {
            return Err(error);
        }
        if !(1..=32).contains(&channels) {
            return Err(format!("Unsupported virtual device channel count: {channels}."));
        }
        let mut context = Box::new(Context { channels, callback: Box::new(on_frames) });
        let mut handle = std::ptr::null_mut();
        let mut diagnostic = [0; DIAGNOSTIC_SIZE];
        let status = unsafe { sr_open_engine(id, c_int::from(input), channels as u32, format, frames,
            (&mut *context as *mut Context).cast(), &mut handle, diagnostic.as_mut_ptr(), diagnostic.len()) };
        let handle = NonNull::new(handle).filter(|_| status == 0).ok_or_else(|| diagnostic_message(&diagnostic, status))?;
        Ok(Self { handle, _context: context })
    }

    pub fn application(id: &str, callback: impl FnMut(Option<&[f32]>, Option<&mut [f32]>) + Send + 'static) -> Result<(Self, u32), String> {
        let id = CString::new(id).map_err(|_| "Invalid application ID.".to_owned())?;
        Self::capture(Some(id), callback)
    }

    pub fn system(callback: impl FnMut(Option<&[f32]>, Option<&mut [f32]>) + Send + 'static) -> Result<(Self, u32), String> {
        Self::capture(None, callback)
    }

    fn capture(app: Option<CString>, callback: impl FnMut(Option<&[f32]>, Option<&mut [f32]>) + Send + 'static) -> Result<(Self, u32), String> {
        let mut context = Box::new(Context { channels: 2, callback: Box::new(callback) });
        let mut handle = std::ptr::null_mut();
        let mut rate = 0;
        let user = (&mut *context as *mut Context).cast();
        let status = unsafe { match &app {
            Some(id) => sr_open_application(id.as_ptr(), frames, user, &mut handle, &mut rate),
            None => sr_open_system(frames, user, &mut handle, &mut rate),
        } };
        let handle = NonNull::new(handle).filter(|_| status == 0).ok_or_else(|| if app.is_some() {
            format!("打开目标应用并播放音频；如仍失败，请检查系统音频录制权限（Core Audio {status}）。")
        } else { format!("系统混音捕获失败。请检查系统音频录制权限（Core Audio {status}）。") })?;
        Ok((Self { handle, _context: context }, rate))
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { sr_close(self.handle.as_ptr()) };
    }
}
