#import "../core_audio.h"

#import <CoreAudio/AudioHardwareTapping.h>
#import <CoreAudio/CATapDescription.h>
#import <AudioToolbox/AudioHardwareService.h>
#import <Foundation/Foundation.h>

#include <assert.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

enum { Driver = 12, Public = 17, PublicIn = 18, PublicOut = 19, Engine = 20, EngineIn = 21, EngineOut = 22,
       Tap = 30, Aggregate = 31, TapStream = 32 };

static const sr_format legacy_format = {48000, 512};
static sr_format published_format = {48000, 512};
static BOOL driver_present = YES;
static BOOL configurable_driver;
static BOOL system_finds_engine;
static unsigned plugin_lookups;
static CFPropertyListRef manifest;
static OSStatus publish_error, start_error, aggregate_error;
static Float64 engine_virtual_rate;
static UInt32 engine_channels = 2;
static UInt32 engine_format_flags = kAudioFormatFlagsNativeFloatPacked;
static UInt32 buffer_frames[2] = {512, 512};
static unsigned buffer_writes[2];
static AudioValueRange buffer_range = {15, 4096};
static AudioObjectID rejected_buffer_device, clamped_buffer_device;
static BOOL fixed_buffer;
static UInt32 buffer_changes_on_start;
static AudioDeviceIOBlock blocks[4];
static BOOL input_enabled[4], output_enabled[4];
static unsigned next_proc, tap_count;
static AudioObjectID target_ids[] = {40, 42};
static BOOL change_on_subscribe;
static AudioObjectID self_process = 71;
static BOOL expect_system;
static Float32 device_gain[] = {0.25f, 0.5f};
static BOOL output_volume_present = YES;
static AudioObjectPropertyListenerBlock process_listener;
static char tap_events[16];
static size_t tap_event_count;
static dispatch_semaphore_t destroy_called;

static int proc_slot(AudioDeviceIOProcID proc) {
    uintptr_t id = (uintptr_t)proc;
    assert(id >= 1 && id <= 4);
    return (int)id - 1;
}

static void return_data(UInt32 *size, void *out, const void *value, UInt32 length) {
    assert(*size >= length);
    memcpy(out, value, length);
    *size = length;
}

static BOOL input_scope(AudioObjectPropertyScope scope) {
    assert(scope == kAudioObjectPropertyScopeInput || scope == kAudioObjectPropertyScopeOutput);
    return scope == kAudioObjectPropertyScopeInput;
}

static size_t endpoint_index(AudioObjectID object) {
    assert(object == Engine || object == Public);
    return object == Engine;
}

static UInt32 process_ids(AudioObjectID ids[4]) {
    UInt32 count = 0;
    ids[count++] = 41;
    for (size_t i = 0; i < 2; i++) {
        if (target_ids[i]) {
            ids[count++] = target_ids[i];
        }
    }
    ids[count++] = 43;
    return count * sizeof(*ids);
}

OSStatus AudioObjectGetPropertyData(AudioObjectID object, const AudioObjectPropertyAddress *address,
                                   UInt32 qualifier_size, const void *qualifier,
                                   UInt32 *size, void *out) {
    assert(address->mElement == kAudioObjectPropertyElementMain);
    switch (address->mSelector) {
    case 'srbd': {
        assert(object == Driver && address->mScope == kAudioObjectPropertyScopeGlobal && manifest);
        CFPropertyListRef current = CFRetain(manifest);
        return_data(size, out, &current, sizeof(current));
        return noErr;
    }
    case kAudioHardwarePropertyTranslateBundleIDToPlugIn: {
        assert(object == kAudioObjectSystemObject && address->mScope == kAudioObjectPropertyScopeGlobal);
        assert(qualifier_size == sizeof(CFStringRef));
        assert(CFEqual(*(const CFStringRef *)qualifier, CFSTR("io.soundrouter.driver")));
        AudioObjectID plugin = driver_present ? Driver : kAudioObjectUnknown;
        return_data(size, out, &plugin, sizeof(plugin));
        return noErr;
    }
    case kAudioHardwarePropertyTranslatePIDToProcessObject:
        assert(object == kAudioObjectSystemObject && qualifier_size == sizeof(pid_t) && *(const pid_t *)qualifier == getpid());
        return_data(size, out, &self_process, sizeof(self_process));
        return noErr;
    case kAudioHardwarePropertyTranslateUIDToDevice: {
        assert(object == kAudioObjectSystemObject || object == Driver);
        assert(address->mScope == kAudioObjectPropertyScopeGlobal && qualifier_size == sizeof(CFStringRef));
        CFStringRef uid = *(const CFStringRef *)qualifier;
        AudioObjectID device = Public;
        if (CFEqual(uid, CFSTR("fixture.volume"))) {
            device = 80;
        } else if (CFEqual(uid, CFSTR("io.soundrouter.engine.18446744073709551615"))) {
            if (object == Driver) {
                plugin_lookups++;
            }
            device = (system_finds_engine || object == Driver) ? Engine : kAudioObjectUnknown;
        } else {
            assert(object == kAudioObjectSystemObject && CFEqual(uid, CFSTR("io.soundrouter.device.18446744073709551615")));
        }
        return_data(size, out, &device, sizeof(device));
        return noErr;
    }
    case kAudioDevicePropertyStreams: {
        assert(object == Engine || object == Public || object == Aggregate);
        BOOL input = input_scope(address->mScope);
        AudioObjectID stream = object == Public ? (input ? PublicIn : PublicOut) : (input ? EngineIn : EngineOut);
        if (object == Aggregate) {
            assert(address->mScope == kAudioObjectPropertyScopeInput);
            stream = TapStream;
        }
        return_data(size, out, &stream, sizeof(stream));
        return noErr;
    }
    case kAudioHardwareServiceDeviceProperty_VirtualMainVolume:
    case kAudioDevicePropertyVolumeScalar: {
        assert(object == 80);
        return_data(size, out, &device_gain[input_scope(address->mScope) ? 0 : 1], sizeof(Float32));
        return noErr;
    }
    case kAudioDevicePropertyNominalSampleRate: {
        (void)endpoint_index(object);
        assert(address->mScope == kAudioObjectPropertyScopeGlobal);
        const Float64 nominal = published_format.sample_rate;
        return_data(size, out, &nominal, sizeof(nominal));
        return noErr;
    }
    case kAudioDevicePropertyLatency: {
        (void)endpoint_index(object);
        assert(address->mScope == kAudioObjectPropertyScopeInput);
        const UInt32 latency = 2 * published_format.buffer_frames;
        return_data(size, out, &latency, sizeof(latency));
        return noErr;
    }
    case kAudioDevicePropertyBufferFrameSize: {
        size_t endpoint = endpoint_index(object);
        assert(address->mScope == kAudioObjectPropertyScopeGlobal);
        return_data(size, out, &buffer_frames[endpoint], sizeof(UInt32));
        return noErr;
    }
    case kAudioDevicePropertyBufferFrameSizeRange:
        (void)endpoint_index(object);
        assert(address->mScope == kAudioObjectPropertyScopeGlobal);
        return_data(size, out, &buffer_range, sizeof(buffer_range));
        return noErr;
    case kAudioStreamPropertyVirtualFormat:
    case kAudioStreamPropertyPhysicalFormat: {
        BOOL tap = object == TapStream;
        BOOL engine = object == EngineIn || object == EngineOut;
        assert(tap || engine || object == PublicIn || object == PublicOut);
        assert(address->mScope == kAudioObjectPropertyScopeGlobal);
        UInt32 channels = engine ? engine_channels : 2;
        Float64 sample_rate = tap ? 44100 : published_format.sample_rate;
        if (engine && address->mSelector == kAudioStreamPropertyVirtualFormat && engine_virtual_rate) {
            sample_rate = engine_virtual_rate;
        }
        AudioStreamBasicDescription format = {
            .mSampleRate = sample_rate,
            .mFormatID = kAudioFormatLinearPCM,
            .mFormatFlags = engine ? engine_format_flags : kAudioFormatFlagsNativeFloatPacked,
            .mBytesPerFrame = channels * sizeof(float),
            .mBytesPerPacket = channels * sizeof(float),
            .mFramesPerPacket = 1,
            .mChannelsPerFrame = channels,
            .mBitsPerChannel = 32,
        };
        return_data(size, out, &format, sizeof(format));
        return noErr;
    }
    case kAudioHardwarePropertyProcessObjectList: {
        AudioObjectID processes[4];
        assert(object == kAudioObjectSystemObject);
        UInt32 length = process_ids(processes);
        return_data(size, out, processes, length);
        return noErr;
    }
    case kAudioProcessPropertyBundleID: {
        if (object == 43) {
            return kAudioHardwareBadObjectError; // exited since the snapshot
        }
        assert(object == 41 || object == target_ids[0] || object == target_ids[1]);
        CFStringRef identifier = object == 41 ? CFSTR("io.test.other") : CFSTR("io.test.target");
        identifier = CFRetain(identifier);
        return_data(size, out, &identifier, sizeof(identifier));
        return noErr;
    }
    case kAudioTapPropertyUID: {
        assert(object == Tap);
        CFStringRef uid = CFRetain(CFSTR("test-tap-uid"));
        return_data(size, out, &uid, sizeof(uid));
        return noErr;
    }
    default:
        assert(0);
    }
}

OSStatus AudioObjectGetPropertyDataSize(AudioObjectID object, const AudioObjectPropertyAddress *address,
                                       UInt32 qualifier_size, const void *qualifier, UInt32 *size) {
    assert(qualifier_size == 0 && qualifier == NULL);
    if (address->mSelector == kAudioDevicePropertyStreams) {
        assert(object == Engine || object == Aggregate);
        (void)input_scope(address->mScope);
        *size = sizeof(AudioObjectID);
    } else {
        assert(object == kAudioObjectSystemObject && address->mSelector == kAudioHardwarePropertyProcessObjectList);
        AudioObjectID processes[4];
        *size = process_ids(processes);
    }
    return noErr;
}

Boolean AudioObjectHasProperty(AudioObjectID object, const AudioObjectPropertyAddress *address) {
    if (object == 80) {
        if (input_scope(address->mScope)) return address->mSelector == kAudioDevicePropertyVolumeScalar;
        return output_volume_present && address->mSelector == kAudioHardwareServiceDeviceProperty_VirtualMainVolume;
    }
    assert(object == Driver && address->mSelector == 'srfm');
    assert(address->mScope == kAudioObjectPropertyScopeGlobal && address->mElement == kAudioObjectPropertyElementMain);
    return configurable_driver;
}

OSStatus AudioObjectIsPropertySettable(AudioObjectID object, const AudioObjectPropertyAddress *address,
                                       Boolean *settable) {
    if (object == 80) { *settable = !input_scope(address->mScope); return noErr; }
    (void)endpoint_index(object);
    assert(address->mSelector == kAudioDevicePropertyBufferFrameSize && address->mScope == kAudioObjectPropertyScopeGlobal);
    *settable = !fixed_buffer;
    return noErr;
}

OSStatus AudioObjectSetPropertyData(AudioObjectID object, const AudioObjectPropertyAddress *address,
                                   UInt32 qualifier_size, const void *qualifier, UInt32 size, const void *data) {
    assert(address->mElement == kAudioObjectPropertyElementMain && qualifier_size == 0 && qualifier == NULL);
    if (object == 80) {
        assert(address->mSelector == kAudioHardwareServiceDeviceProperty_VirtualMainVolume && address->mScope == kAudioObjectPropertyScopeOutput && size == sizeof(Float32));
        device_gain[1] = *(const Float32 *)data;
        return noErr;
    }
    if (address->mSelector == 'srbd') {
        assert(object == Driver && address->mScope == kAudioObjectPropertyScopeGlobal);
        assert(size == sizeof(CFPropertyListRef));
        if (publish_error != noErr) {
            return publish_error;
        }
        if (!configurable_driver) {
            for (NSDictionary *entry in (__bridge NSArray *)*(const CFPropertyListRef *)data) {
                if (entry.count != 3) {
                    return kAudioHardwareIllegalOperationError;
                }
            }
        }
        if (manifest) {
            CFRelease(manifest);
        }
        manifest = CFRetain(*(const CFPropertyListRef *)data);
    } else if (address->mSelector == kAudioDevicePropertyBufferFrameSize) {
        size_t endpoint = endpoint_index(object);
        assert(address->mScope == kAudioObjectPropertyScopeGlobal && size == sizeof(UInt32));
        UInt32 requested = *(const UInt32 *)data;
        ++buffer_writes[endpoint];
        if (object == rejected_buffer_device) {
            return kAudioDevicePermissionsError;
        }
        buffer_frames[endpoint] = object == clamped_buffer_device && requested != 512 ? 256 : requested;
    } else {
        assert(object == Engine && address->mSelector == kAudioDevicePropertyIOProcStreamUsage);
        const AudioHardwareIOProcStreamUsage *usage = data;
        assert(usage->mNumberStreams == 1 && size == sizeof(*usage));
        int slot = proc_slot((AudioDeviceIOProcID)usage->mIOProc);
        assert(blocks[slot]);
        (input_scope(address->mScope) ? input_enabled : output_enabled)[slot] = usage->mStreamIsOn[0] != 0;
    }
    return noErr;
}

OSStatus AudioDeviceCreateIOProcIDWithBlock(AudioDeviceIOProcID *proc, AudioObjectID device,
                                           dispatch_queue_t queue, AudioDeviceIOBlock block) {
    assert((device == Engine || device == Aggregate) && !queue && next_proc < 4);
    *proc = (AudioDeviceIOProcID)(uintptr_t)(next_proc + 1);
    blocks[next_proc] = [block copy];
    input_enabled[next_proc] = output_enabled[next_proc] = YES;
    next_proc++;
    return noErr;
}

OSStatus AudioDeviceStart(AudioObjectID device, AudioDeviceIOProcID proc) {
    int slot = proc_slot(proc);
    assert(blocks[slot]);
    if (device == Engine) {
        assert(input_enabled[slot] != output_enabled[slot]);
        if (buffer_changes_on_start) {
            buffer_frames[endpoint_index(Engine)] = buffer_changes_on_start;
        }
    } else {
        assert(device == Aggregate);
        tap_events[tap_event_count++] = 'S';
    }
    return start_error;
}

OSStatus AudioDeviceStop(AudioObjectID device, AudioDeviceIOProcID proc) {
    assert(blocks[proc_slot(proc)]);
    if (device == Aggregate) {
        tap_events[tap_event_count++] = 's';
    }
    return destroy_called ? kAudioHardwareBadDeviceError : noErr;
}

OSStatus AudioDeviceDestroyIOProcID(AudioObjectID device, AudioDeviceIOProcID proc) {
    int slot = proc_slot(proc);
    assert(blocks[slot]);
    blocks[slot] = nil;
    if (device == Aggregate) {
        tap_events[tap_event_count++] = 'i';
    }
    if (destroy_called) {
        dispatch_semaphore_signal(destroy_called);
        return kAudioHardwareBadDeviceError;
    }
    return noErr;
}

OSStatus AudioObjectAddPropertyListenerBlock(AudioObjectID object, const AudioObjectPropertyAddress *address,
                                             dispatch_queue_t queue, AudioObjectPropertyListenerBlock listener) {
    assert(object == kAudioObjectSystemObject && address->mSelector == kAudioHardwarePropertyProcessObjectList);
    assert(queue && !process_listener);
    process_listener = [listener copy];
    if (change_on_subscribe) {
        target_ids[0]++;
    }
    tap_events[tap_event_count++] = 'L';
    return noErr;
}

OSStatus AudioObjectRemovePropertyListenerBlock(AudioObjectID object, const AudioObjectPropertyAddress *address,
                                                dispatch_queue_t queue, AudioObjectPropertyListenerBlock listener) {
    assert(object == kAudioObjectSystemObject && address->mSelector == kAudioHardwarePropertyProcessObjectList);
    assert(queue && listener == process_listener);
    process_listener = nil;
    tap_events[tap_event_count++] = 'l';
    return noErr;
}

OSStatus AudioHardwareCreateProcessTap(CATapDescription *description, AudioObjectID *tap) {
    NSMutableSet *expected = [NSMutableSet set];
    for (size_t i = 0; i < 2; i++) {
        if (target_ids[i]) {
            [expected addObject:@(target_ids[i])];
        }
    }
    if (expect_system) expected = [NSMutableSet setWithObject:@(self_process)];
    assert([[NSSet setWithArray:description.processes] isEqualToSet:expected]);
    assert(description.isPrivate && description.isMixdown && !description.isMono && description.isExclusive == expect_system);
    assert(description.muteBehavior == CATapUnmuted);
    *tap = Tap;
    tap_count++;
    tap_events[tap_event_count++] = 'T';
    return noErr;
}

OSStatus AudioHardwareDestroyProcessTap(AudioObjectID tap) {
    assert(tap == Tap);
    tap_events[tap_event_count++] = 't';
    return noErr;
}

OSStatus AudioHardwareCreateAggregateDevice(CFDictionaryRef description, AudioObjectID *device) {
    NSDictionary *composition = (__bridge NSDictionary *)description;
    assert([composition[@kAudioAggregateDeviceIsPrivateKey] intValue] == 1);
    assert([composition[@kAudioAggregateDeviceTapAutoStartKey] intValue] == 0);
    assert(composition[@kAudioAggregateDeviceSubDeviceListKey] == nil);
    NSArray *taps = composition[@kAudioAggregateDeviceTapListKey];
    assert(taps.count == 1 && [taps[0][@kAudioSubTapUIDKey] isEqualToString:@"test-tap-uid"]);
    tap_events[tap_event_count++] = 'A';
    if (aggregate_error != noErr) {
        return aggregate_error;
    }
    *device = Aggregate;
    return noErr;
}

OSStatus AudioHardwareDestroyAggregateDevice(AudioObjectID device) {
    assert(device == Aggregate);
    tap_events[tap_event_count++] = 'a';
    return noErr;
}

static void test_manifest(void) {
    const uint64_t ids[] = {UINT64_MAX, 7};
    const char *names[] = {"声道", "Bus"};
    const uint32_t channels[] = {2, 16};
    sr_format formats[] = {legacy_format, legacy_format};
    assert(sr_driver_present() == 1 && sr_driver_format_version() == 1);
    assert(sr_publish(ids, names, channels, formats, 2) == noErr);
    NSArray *board = (__bridge NSArray *)manifest;
    assert(board.count == 2);
    assert(([board[0] isEqual:@{@"id": @"18446744073709551615", @"name": @"声道", @"channels": @2}]));
    assert(([board[1] isEqual:@{@"id": @"7", @"name": @"Bus", @"channels": @16}]));
    assert(CFGetTypeID((__bridge CFTypeRef)board[1][@"channels"]) == CFNumberGetTypeID());
    const uint64_t mixed_ids[] = {ids[0], ids[1], 9};
    const char *mixed_names[] = {NULL, "Bus", NULL};
    const uint32_t mixed_channels[] = {2, 8, 4};
    const sr_format mixed_formats[] = {{44100, 128}, legacy_format, {96000, 256}};
    assert(sr_publish(mixed_ids, mixed_names, mixed_channels, mixed_formats, 3) == noErr);
    NSArray *mixed = (__bridge NSArray *)manifest;
    assert(mixed.count == 2 && [mixed[0] isEqual:board[0]]);
    assert([mixed[1][@"channels"] intValue] == 8);

    formats[1] = (sr_format){96000, 1024};
    assert(sr_publish(ids, names, channels, formats, 2) == kAudioHardwareIllegalOperationError);
    configurable_driver = YES;
    assert(sr_driver_format_version() == 2 && sr_publish(ids, names, channels, formats, 2) == noErr);
    board = (__bridge NSArray *)manifest;
    assert(([board[0] isEqual:@{@"id": @"18446744073709551615", @"name": @"声道", @"channels": @2}]));
    assert(([board[1] isEqual:@{@"id": @"7", @"name": @"Bus", @"channels": @16,
                                @"sample_rate": @96000, @"buffer_frames": @1024}]));
    publish_error = kAudioDevicePermissionsError;
    assert(sr_publish(NULL, NULL, NULL, NULL, 0) == publish_error && CFArrayGetCount(manifest) == 2);
    publish_error = noErr;
    names[1] = "\xff";
    assert(sr_publish(ids, names, channels, formats, 2) == kAudioHardwareIllegalOperationError);
    assert(CFArrayGetCount(manifest) == 2);
    assert(sr_publish(NULL, NULL, NULL, NULL, 0) == noErr && CFArrayGetCount(manifest) == 0);
    CFRelease(manifest);
    manifest = NULL;
    driver_present = NO;
    assert(sr_driver_present() == 0 && sr_driver_format_version() == 0);
    assert(sr_publish(NULL, NULL, NULL, NULL, 0) == kAudioHardwareBadObjectError);
    driver_present = YES;
}

static void receive(void *user, const float *in, float *out, uint32_t frames) {
    assert(in && !out && frames == 2 && in[3] == 4);
    ++*(unsigned *)user;
}

static void send_audio(void *user, const float *in, float *out, uint32_t frames) {
    assert(!in && out && frames == 2);
    out[3] = 5;
    ++*(unsigned *)user;
}

static void run_io(AudioDeviceIOBlock block, AudioBufferList *in, AudioBufferList *out) {
    const AudioTimeStamp ts = {0};
    block(&ts, in, &ts, out, &ts);
}

typedef struct {
    uint32_t expected_frames;
    unsigned calls;
} FrameCounter;

static void receive_block(void *user, const float *in, float *out, uint32_t frames) {
    FrameCounter *counter = user;
    assert(in && !out && frames == counter->expected_frames && in[frames * 2 - 1] == 1.25f);
    ++counter->calls;
}

static void test_buffer_control(void) {
    char error[384];
    const sr_format target = {44100, 128};
    assert(sr_configure_device(UINT64_MAX, 2, legacy_format, error, sizeof(error)) == noErr);
    assert(buffer_writes[0] == 0 && buffer_writes[1] == 0);
    assert(sr_configure_device(UINT64_MAX, 2, target, error, sizeof(error)) == kAudioHardwareNotReadyError);
    assert(strstr(error, "48000 Hz, requested 44100 Hz") && buffer_writes[0] == 0 && buffer_writes[1] == 0);

    published_format = target;
    buffer_range.mMinimum = 256;
    assert(sr_configure_device(UINT64_MAX, 2, target, error, sizeof(error)) == kAudioDeviceUnsupportedFormatError);
    assert(strstr(error, "256 to 4096 frames, requested 128 frames") && buffer_writes[0] == 0 && buffer_writes[1] == 0);
    buffer_range.mMinimum = 15;
    fixed_buffer = YES;
    assert(sr_configure_device(UINT64_MAX, 2, target, error, sizeof(error)) == kAudioHardwareUnsupportedOperationError);
    assert(strstr(error, "fixed at 512 frames, requested 128 frames") && buffer_writes[0] == 0 && buffer_writes[1] == 0);
    fixed_buffer = NO;

    rejected_buffer_device = Engine;
    assert(sr_configure_device(UINT64_MAX, 2, target, error, sizeof(error)) == kAudioDevicePermissionsError);
    assert(strstr(error, "Hidden endpoint rejected a 128-frame buffer"));
    assert(buffer_frames[0] == 512 && buffer_frames[1] == 512);
    assert(buffer_writes[0] == 2 && buffer_writes[1] == 1);
    rejected_buffer_device = 0;
    clamped_buffer_device = Engine;
    assert(sr_configure_device(UINT64_MAX, 2, target, error, sizeof(error)) == kAudioDeviceUnsupportedFormatError);
    assert(strstr(error, "Hidden endpoint reports a 256-frame buffer, requested 128 frames"));
    assert(buffer_frames[0] == 512 && buffer_frames[1] == 512);
    clamped_buffer_device = 0;

    const sr_format settings[] = {target, {96000, 256}, {96000, 1024}, legacy_format};
    for (size_t i = 0; i < 4; ++i) {
        published_format = settings[i];
        assert(sr_configure_device(UINT64_MAX, 2, published_format, error, sizeof(error)) == noErr);
        assert(buffer_frames[0] == settings[i].buffer_frames && buffer_frames[1] == settings[i].buffer_frames);
        const unsigned writes = buffer_writes[0] + buffer_writes[1];
        assert(sr_configure_device(UINT64_MAX, 2, published_format, error, sizeof(error)) == noErr);
        assert(buffer_writes[0] + buffer_writes[1] == writes);

        void *handle = NULL;
        FrameCounter counter = {.expected_frames = published_format.buffer_frames};
        assert(sr_open_engine(UINT64_MAX, 1, 2, published_format, receive_block, &counter, &handle, error, sizeof(error)) == noErr);
        float samples[2 * 1025] = {0};
        samples[counter.expected_frames * 2 - 1] = 1.25f;
        AudioBufferList buffers = {.mNumberBuffers = 1, .mBuffers = {{2, counter.expected_frames * 2 * sizeof(float), samples}}};
        run_io(blocks[i], &buffers, NULL);
        assert(counter.calls == 1);

        // Drift compensation can change the number of frames in a callback.
        ++counter.expected_frames;
        samples[counter.expected_frames * 2 - 1] = 1.25f;
        buffers.mBuffers[0].mDataByteSize += 2 * sizeof(float);
        run_io(blocks[i], &buffers, NULL);
        assert(counter.calls == 2);
        sr_close(handle);
    }
    next_proc = 0;
    void *handle = (void *)1;
    buffer_frames[1] = 256;
    assert(sr_open_engine(UINT64_MAX, 1, 2, legacy_format, receive, NULL, &handle, error, sizeof(error)) == kAudioDeviceUnsupportedFormatError);
    assert(!handle && !next_proc && strstr(error, "256-frame buffer, requested 512 frames"));
    buffer_frames[1] = 512;
    buffer_changes_on_start = 256;
    assert(sr_open_engine(UINT64_MAX, 1, 2, legacy_format, receive, NULL, &handle, error, sizeof(error)) == kAudioDeviceUnsupportedFormatError);
    assert(!handle && !blocks[0] && strstr(error, "256-frame buffer, requested 512 frames"));
    buffer_changes_on_start = 0;
    buffer_frames[1] = 512;
    next_proc = 0;
}

static dispatch_semaphore_t callback_entered, callback_release;

static void await_signal(dispatch_semaphore_t sem) {
    assert(dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, 2 * NSEC_PER_SEC)) == 0);
}

static void hold_callback(void *user, const float *in, float *out, uint32_t frames) {
    receive(user, in, out, frames);
    dispatch_semaphore_signal(callback_entered);
    await_signal(callback_release);
    ++*(unsigned *)user;
}

static void test_duplex_and_close(void) {
    void *input = NULL, *output = NULL;
    __block unsigned received = 0, sent = 0;
    float captured[] = {1, 2, 3, 4}, played[] = {0, 0, 0, 0};
    __block AudioBufferList in = {.mNumberBuffers = 1, .mBuffers = {{2, sizeof(captured), captured}}};
    AudioBufferList out = {.mNumberBuffers = 1, .mBuffers = {{2, sizeof(played), played}}};

    char error[384];
    engine_virtual_rate = 44100;
    assert(sr_open_engine(UINT64_MAX, 1, 2, legacy_format, receive, &received, &input, error, sizeof(error)) == kAudioDeviceUnsupportedFormatError);
    assert(strstr(error, "Hidden endpoint input client format is 44100 Hz"));
    engine_virtual_rate = 0;
    engine_format_flags |= kAudioFormatFlagIsNonInterleaved;
    assert(sr_open_engine(UINT64_MAX, 1, 2, legacy_format, receive, &received, &input, NULL, 0) == kAudioDeviceUnsupportedFormatError);
    engine_format_flags &= ~kAudioFormatFlagIsNonInterleaved;
    assert(sr_open_engine(UINT64_MAX, 1, 4, legacy_format, receive, &received, &input, NULL, 0) == kAudioDeviceUnsupportedFormatError);
    assert(next_proc == 0 && !input);

    plugin_lookups = 0;
    assert(sr_open_engine(UINT64_MAX, 1, 2, legacy_format, receive, &received, &input, NULL, 0) == noErr && input);
    assert(plugin_lookups == 1 && input_enabled[0] && !output_enabled[0]);
    system_finds_engine = YES;
    assert(sr_open_engine(UINT64_MAX, 0, 2, legacy_format, send_audio, &sent, &output, NULL, 0) == noErr && output);
    assert(plugin_lookups == 1 && !input_enabled[1] && output_enabled[1]);
    // Even if given both buffers, each callback uses only its direction.
    run_io(blocks[0], &in, &out);
    assert(received == 1 && sent == 0 && played[3] == 0);
    run_io(blocks[1], &in, &out);
    assert(received == 1 && sent == 1 && played[3] == 5);
    sr_close(input);
    assert(!blocks[0] && blocks[1]);
    sr_close(output);

    callback_entered = dispatch_semaphore_create(0);
    callback_release = dispatch_semaphore_create(0);
    dispatch_semaphore_t closed = dispatch_semaphore_create(0);
    dispatch_queue_t threads = dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0);
    assert(sr_open_engine(UINT64_MAX, 1, 2, legacy_format, hold_callback, &received, &input, NULL, 0) == noErr);
    AudioDeviceIOBlock late = blocks[2];
    dispatch_async(threads, ^{ run_io(late, &in, NULL); });
    await_signal(callback_entered);
    run_io(late, &in, NULL); // A reentrant IO block must not enter the Rust callback.
    destroy_called = dispatch_semaphore_create(0);
    dispatch_async(threads, ^{
        sr_close(input);
        dispatch_semaphore_signal(closed);
    });
    await_signal(destroy_called);
    assert(dispatch_semaphore_wait(closed, dispatch_time(DISPATCH_TIME_NOW, 20 * NSEC_PER_MSEC)) != 0);
    dispatch_semaphore_signal(callback_release);
    await_signal(closed);
    run_io(late, &in, NULL);
    assert(received == 3);
    destroy_called = nil;
    next_proc = 0;
}

static void test_app_tap(void) {
    unsigned received = 0;
    uint32_t rate = 999;
    void *handle = (void *)1;
    assert(sr_open_application("io.test.absent", receive, &received, &handle, &rate) == kAudioHardwareNotReadyError);
    assert(!handle && !rate && !tap_count);
    assert(sr_open_application("io.test.target", receive, &received, &handle, &rate) == noErr);
    assert(handle && rate == 44100);
    float captured[] = {1, 2, 3, 4};
    AudioBufferList in = {.mNumberBuffers = 1, .mBuffers = {{2, sizeof(captured), captured}}};
    run_io(blocks[0], &in, NULL);
    assert(received == 1);

    // Unrelated process notifications preserve the existing callback. When the
    // target exits, stale buffers no longer count as progress in the Rust mixer.
    const AudioObjectPropertyAddress property = {
        kAudioHardwarePropertyProcessObjectList, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain,
    };
    process_listener(1, &property);
    run_io(blocks[0], &in, NULL);
    assert(received == 2);
    AudioObjectPropertyListenerBlock old_listener = process_listener;
    target_ids[0] = target_ids[1] = 0;
    process_listener(1, &property);
    run_io(blocks[0], &in, NULL);
    assert(received == 2);
    sr_close(handle);
    assert(strcmp(tap_events, "TALSlsiat") == 0);

    tap_event_count = 0;
    assert(sr_open_application("io.test.target", receive, &received, &handle, &rate) == kAudioHardwareNotReadyError);
    assert(!handle && !rate && !tap_event_count);
    target_ids[0] = 44;
    assert(sr_open_application("io.test.target", receive, &received, &handle, &rate) == noErr);
    old_listener(1, &property);
    run_io(blocks[1], &in, NULL);
    assert(handle && rate == 44100 && received == 3);
    sr_close(handle);

    tap_event_count = 0;
    change_on_subscribe = YES;
    assert(sr_open_application("io.test.target", receive, &received, &handle, &rate) == kAudioHardwareNotReadyError);
    assert(!handle && !rate && tap_event_count == 7 && memcmp(tap_events, "TALliat", 7) == 0);
    change_on_subscribe = NO;

    tap_event_count = 0;
    aggregate_error = kAudioHardwareIllegalOperationError;
    assert(sr_open_application("io.test.target", receive, &received, &handle, &rate) == aggregate_error);
    assert(!handle && !rate && tap_event_count == 3 && memcmp(tap_events, "TAt", 3) == 0);
    aggregate_error = noErr;
    tap_event_count = 0;
    start_error = kAudioDevicePermissionsError;
    assert(sr_open_application("io.test.target", receive, &received, &handle, &rate) == start_error);
    assert(!handle && !rate && tap_event_count == 9 && memcmp(tap_events, "TALSlsiat", 9) == 0);
}

static void test_system_tap(void) {
    expect_system = YES;
    next_proc = 0; tap_event_count = 0; start_error = noErr;
    uint32_t rate = 0; unsigned received = 0; void *handle = NULL;
    assert(sr_system_capture_available());
    assert(sr_open_system(receive, &received, &handle, &rate) == noErr);
    assert(rate == 44100 && handle && !process_listener);
    float samples[] = {1, 2, 3, 4};
    AudioBufferList in = {.mNumberBuffers = 1, .mBuffers = {{2, sizeof(samples), samples}}};
    run_io(blocks[0], &in, NULL);
    assert(received == 1);
    sr_close(handle);
    assert(tap_event_count == 7 && memcmp(tap_events, "TASsiat", 7) == 0);
    self_process = kAudioObjectUnknown;
    assert(sr_open_system(receive, &received, &handle, &rate) == kAudioHardwareNotReadyError);
    assert(!rate && !handle && tap_event_count == 7);
}

static void test_device_volume(void) {
    float actual = 0, request = 0.75f;
    int writable = -1;
    assert(sr_device_volume("fixture.volume", 1, NULL, &actual, &writable) == noErr && actual == 0.25f && !writable);
    assert(sr_device_volume("fixture.volume", 1, &request, &actual, &writable) == kAudioHardwareIllegalOperationError && device_gain[0] == 0.25f);
    assert(sr_device_volume("fixture.volume", 0, &request, &actual, &writable) == noErr && actual == request && writable);
    output_volume_present = NO;
    assert(sr_device_volume("fixture.volume", 0, NULL, &actual, &writable) == kAudioHardwareUnknownPropertyError);
}

int main(void) {
    @autoreleasepool {
        if (@available(macOS 14.4, *)) {
            test_manifest();
            test_buffer_control();
            test_duplex_and_close();
            test_app_tap();
            test_system_tap();
            test_device_volume();
            puts("OK: legacy and extended manifests, HAL buffer control and rollback, hidden UID, duplex I/O and tap recovery");
            return 0;
        }
    }
    puts("Mock tap tests require macOS 14.4 or newer");
    return 1;
}
