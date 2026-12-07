//! Real CLAP binary, implemented directly against the C ABI, independently of the host wrappers.
use clap_sys::{
    entry::*,
    events::*,
    ext::{audio_ports::*, params::*, thread_check::*},
    factory::plugin_factory::*,
    host::*,
    id::CLAP_INVALID_ID,
    plugin::*,
    process::*,
    version::CLAP_VERSION,
};
use std::{
    ffi::{c_char, c_void, CStr},
    fs::OpenOptions,
    io::Write,
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
};
const GAIN: u32 = 71;
const METER: u32 = 9;
const ID: &CStr = c"org.cuttlefish.fixture.gain";
fn trace(msg: &str) {
    if let Some(path) = std::env::var_os("CUTTLEFISH_CLAP_FIXTURE_TRACE") {
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(f, "{msg}").unwrap();
    }
}
unsafe extern "C" fn init_entry(path: *const c_char) -> bool {
    trace("entry");
    CStr::from_ptr(path).to_bytes().ends_with(b".clap")
}
unsafe extern "C" fn deinit_entry() {
    trace("exit");
}
unsafe extern "C" fn factory(id: *const c_char) -> *const c_void {
    if CStr::from_ptr(id) == CLAP_PLUGIN_FACTORY_ID {
        (&FACTORY as *const clap_plugin_factory).cast()
    } else {
        null()
    }
}
#[no_mangle]
pub static clap_entry: clap_plugin_entry = clap_plugin_entry {
    clap_version: CLAP_VERSION,
    init: Some(init_entry),
    deinit: Some(deinit_entry),
    get_factory: Some(factory),
};
static FACTORY: clap_plugin_factory = clap_plugin_factory {
    get_plugin_count: Some(count),
    get_plugin_descriptor: Some(desc),
    create_plugin: Some(create),
};
unsafe extern "C" fn count(_: *const clap_plugin_factory) -> u32 {
    1
}
unsafe extern "C" fn desc(_: *const clap_plugin_factory, n: u32) -> *const clap_plugin_descriptor {
    if n == 0 {
        &DESC
    } else {
        null()
    }
}
static DESC: clap_plugin_descriptor = clap_plugin_descriptor {
    clap_version: CLAP_VERSION,
    id: ID.as_ptr(),
    name: c"Fixture Gain".as_ptr(),
    vendor: c"cuttlefish".as_ptr(),
    url: null(),
    manual_url: null(),
    support_url: null(),
    version: c"1".as_ptr(),
    description: null(),
    features: FEATURES.0.as_ptr(),
};
struct Features([*const c_char; 3]);
unsafe impl Sync for Features {} // static C strings and null terminator
static FEATURES: Features = Features([c"audio-effect".as_ptr(), c"stereo".as_ptr(), null()]);
struct Gain {
    plugin: clap_plugin,
    host: *const clap_host,
    active: AtomicBool,
    running: AtomicBool,
    gain: AtomicU64,
    clock: AtomicU64,
}
unsafe fn state<'a>(p: *const clap_plugin) -> &'a Gain {
    &*(*p).plugin_data.cast()
}
unsafe fn on_thread(host: *const clap_host, audio: bool) -> bool {
    let check = ((*host).get_extension.unwrap())(host, CLAP_EXT_THREAD_CHECK.as_ptr())
        .cast::<clap_host_thread_check>();
    !check.is_null()
        && if audio {
            ((*check).is_audio_thread.unwrap())(host)
        } else {
            ((*check).is_main_thread.unwrap())(host)
        }
}
unsafe extern "C" fn create(
    _: *const clap_plugin_factory,
    host: *const clap_host,
    id: *const c_char,
) -> *const clap_plugin {
    if CStr::from_ptr(id) != ID {
        return null();
    }
    let data = Box::into_raw(Box::new(Gain {
        plugin: clap_plugin {
            desc: &DESC,
            plugin_data: null_mut(),
            init: Some(init),
            destroy: Some(destroy),
            activate: Some(activate),
            deactivate: Some(deactivate),
            start_processing: Some(start),
            stop_processing: Some(stop),
            reset: Some(reset),
            process: Some(render),
            get_extension: Some(extension),
            on_main_thread: Some(on_main),
        },
        host,
        active: false.into(),
        running: false.into(),
        gain: 1.0f64.to_bits().into(),
        clock: 0.into(),
    }));
    (*data).plugin.plugin_data = data.cast();
    std::ptr::addr_of!((*data).plugin)
}
unsafe extern "C" fn init(p: *const clap_plugin) -> bool {
    trace("init");
    on_thread(state(p).host, false)
}
unsafe extern "C" fn destroy(p: *const clap_plugin) {
    let g = Box::from_raw((*p).plugin_data.cast::<Gain>());
    trace(if !g.active.load(Relaxed) && on_thread(g.host, false) {
        "destroy"
    } else {
        "BAD destroy"
    });
}
unsafe extern "C" fn activate(p: *const clap_plugin, rate: f64, min: u32, max: u32) -> bool {
    let g = state(p);
    if g.active.load(Relaxed) || !on_thread(g.host, false) || rate <= 0.0 || min != 1 || max < min {
        return false;
    }
    g.active.store(true, Relaxed);
    trace("activate");
    true
}
unsafe extern "C" fn deactivate(p: *const clap_plugin) {
    let g = state(p);
    trace(
        if g.active.load(Relaxed) && !g.running.load(Relaxed) && on_thread(g.host, false) {
            "deactivate"
        } else {
            "BAD deactivate"
        },
    );
    g.active.store(false, Relaxed);
}
unsafe extern "C" fn start(p: *const clap_plugin) -> bool {
    let g = state(p);
    if !on_thread(g.host, true) || !g.active.load(Relaxed) || g.running.load(Relaxed) {
        return false;
    }
    g.running.store(true, Relaxed);
    trace("start");
    true
}
unsafe extern "C" fn stop(p: *const clap_plugin) {
    let g = state(p);
    trace(if on_thread(g.host, true) && g.running.load(Relaxed) {
        "stop"
    } else {
        "BAD stop"
    });
    g.running.store(false, Relaxed);
}
unsafe extern "C" fn reset(p: *const clap_plugin) {
    state(p).clock.store(0, Relaxed);
}
unsafe extern "C" fn on_main(p: *const clap_plugin) {
    let g = state(p);
    if on_thread(g.host, false) {
        trace("callback");
    }
}
unsafe extern "C" fn extension(_: *const clap_plugin, id: *const c_char) -> *const c_void {
    match CStr::from_ptr(id) {
        x if x == CLAP_EXT_AUDIO_PORTS => (&PORTS as *const clap_plugin_audio_ports).cast(),
        x if x == CLAP_EXT_PARAMS => (&PARAMS as *const clap_plugin_params).cast(),
        _ => null(),
    }
}
static PORTS: clap_plugin_audio_ports = clap_plugin_audio_ports {
    count: Some(port_count),
    get: Some(port_get),
};
unsafe extern "C" fn port_count(_: *const clap_plugin, _: bool) -> u32 {
    1
}
unsafe extern "C" fn port_get(
    _: *const clap_plugin,
    index: u32,
    _: bool,
    out: *mut clap_audio_port_info,
) -> bool {
    if index != 0 {
        return false;
    }
    *out = clap_audio_port_info {
        id: 0,
        name: [0; 256],
        flags: CLAP_AUDIO_PORT_IS_MAIN,
        channel_count: 2,
        port_type: CLAP_PORT_STEREO.as_ptr(),
        in_place_pair: CLAP_INVALID_ID,
    };
    true
}
static PARAMS: clap_plugin_params = clap_plugin_params {
    count: Some(param_count),
    get_info: Some(param_info),
    get_value: Some(param_value),
    value_to_text: Some(to_text),
    text_to_value: Some(from_text),
    flush: Some(flush),
};
unsafe extern "C" fn param_count(_: *const clap_plugin) -> u32 {
    2
}
unsafe extern "C" fn param_info(
    _: *const clap_plugin,
    index: u32,
    out: *mut clap_param_info,
) -> bool {
    let (id, name, flags) = match index {
        0 => (GAIN, c"Gain", CLAP_PARAM_IS_AUTOMATABLE),
        1 => (METER, c"Meter", CLAP_PARAM_IS_READONLY),
        _ => return false,
    };
    *out = std::mem::zeroed();
    (*out).id = id;
    (*out).flags = flags;
    (*out).max_value = 4.;
    (*out).default_value = if id == GAIN { 1. } else { 0. };
    std::ptr::copy_nonoverlapping(
        name.as_ptr(),
        (*out).name.as_mut_ptr(),
        name.to_bytes_with_nul().len(),
    );
    true
}
unsafe extern "C" fn param_value(p: *const clap_plugin, id: u32, out: *mut f64) -> bool {
    match id {
        GAIN => *out = f64::from_bits(state(p).gain.load(Relaxed)),
        METER => *out = 0.,
        _ => return false,
    };
    true
}
unsafe extern "C" fn to_text(
    _: *const clap_plugin,
    _: u32,
    _: f64,
    _: *mut c_char,
    _: u32,
) -> bool {
    false
}
unsafe extern "C" fn from_text(
    _: *const clap_plugin,
    _: u32,
    _: *const c_char,
    _: *mut f64,
) -> bool {
    false
}
unsafe fn edits(g: &Gain, events: *const clap_input_events) -> bool {
    let mut gain_events = 0;
    for i in 0..((*events).size.unwrap())(events) {
        let e = ((*events).get.unwrap())(events, i);
        if e.is_null()
            || (*e).type_ != CLAP_EVENT_PARAM_VALUE
            || (*e).space_id != CLAP_CORE_EVENT_SPACE_ID
            || (*e).time != 0
        {
            return false;
        }
        let e = &*e.cast::<clap_event_param_value>();
        if e.param_id != GAIN
            || e.note_id != -1
            || e.channel != -1
            || e.key != -1
            || e.port_index != -1
            || !(0.0..=4.0).contains(&e.value)
        {
            return false;
        }
        g.gain.store(e.value.to_bits(), Relaxed);
        gain_events += 1;
    }
    gain_events <= 1
}
unsafe extern "C" fn flush(
    p: *const clap_plugin,
    input: *const clap_input_events,
    _: *const clap_output_events,
) {
    edits(state(p), input);
}
unsafe extern "C" fn render(
    p: *const clap_plugin,
    data: *const clap_process,
) -> clap_process_status {
    let g = state(p);
    let d = &*data;
    if !on_thread(g.host, true)
        || !g.running.load(Relaxed)
        || d.steady_time != g.clock.load(Relaxed) as i64
        || d.audio_inputs_count != 1
        || d.audio_outputs_count != 1
        || !edits(g, d.in_events)
    {
        return CLAP_PROCESS_ERROR;
    }
    if g.clock.load(Relaxed) == 0 {
        ((*g.host).request_callback.unwrap())(g.host);
    }
    g.clock.fetch_add(d.frames_count as u64, Relaxed);
    let (input, out) = (&*d.audio_inputs, &mut *d.audio_outputs);
    if input.channel_count != 2
        || out.channel_count != 2
        || input.data32.is_null()
        || out.data32.is_null()
    {
        return CLAP_PROCESS_ERROR;
    }
    let gain = f64::from_bits(g.gain.load(Relaxed)) as f32;
    for ch in 0..2 {
        for i in 0..d.frames_count as usize {
            *(*out.data32.add(ch)).add(i) = *(*input.data32.add(ch)).add(i) * gain;
        }
    }
    // Signal failure after writing to catch hosts that accidentally publish partially written samples.
    if **input.data32 == -0.875 {
        return CLAP_PROCESS_ERROR;
    }
    CLAP_PROCESS_CONTINUE
}
