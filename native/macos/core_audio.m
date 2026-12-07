#import "core_audio.h"

#import <AppKit/AppKit.h>
#import <AudioToolbox/AudioHardwareService.h>
#import <AppKit/NSWorkspace.h>
#import <AVFoundation/AVCaptureDevice.h>
#import <CoreAudio/AudioHardware.h>
#import <CoreAudio/AudioHardwareTapping.h>
#import <CoreAudio/CATapDescription.h>
#import <Foundation/Foundation.h>

#include <math.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

int sr_input_permission(void) {
    @autoreleasepool {
        // An unbundled CLI retains its terminal's existing Core Audio contract.
        if (![NSBundle.mainBundle objectForInfoDictionaryKey:@"NSMicrophoneUsageDescription"]) return 1;
        switch ([AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio]) {
            case AVAuthorizationStatusAuthorized: return 1;
            case AVAuthorizationStatusNotDetermined: {
                static dispatch_once_t request;
                dispatch_once(&request, ^{
                    [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio completionHandler:^(BOOL granted) { (void)granted; }];
                });
                return 0;
            }
            default: return -1;
        }
    }
}

static const AudioObjectPropertySelector SRBoard = 'srbd';
static const AudioObjectPropertySelector SRBoardFormats = 'srfm';
static const AudioObjectPropertyAddress SRProcessList = {
    kAudioHardwarePropertyProcessObjectList, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain,
};

static AudioObjectPropertyAddress sr_address(AudioObjectPropertySelector selector,
                                             AudioObjectPropertyScope scope) {
    return (AudioObjectPropertyAddress){selector, scope, kAudioObjectPropertyElementMain};
}

static OSStatus sr_get(AudioObjectID object, AudioObjectPropertySelector selector,
                       AudioObjectPropertyScope scope, UInt32 size, void *value) {
    AudioObjectPropertyAddress address = sr_address(selector, scope);
    UInt32 actual = size;
    OSStatus status = AudioObjectGetPropertyData(object, &address, 0, NULL, &actual, value);
    if (status == noErr && actual != size) {
        return kAudioHardwareBadPropertySizeError;
    }
    return status;
}

static OSStatus sr_translate(AudioObjectID object, AudioObjectPropertySelector selector,
                             CFStringRef key, AudioObjectID *result) {
    AudioObjectPropertyAddress address = sr_address(selector, kAudioObjectPropertyScopeGlobal);
    UInt32 size = sizeof(*result);
    *result = kAudioObjectUnknown;
    OSStatus status = AudioObjectGetPropertyData(object, &address, sizeof(key), &key,
                                                 &size, result);
    if (status == noErr && size != sizeof(*result)) {
        return kAudioHardwareBadPropertySizeError;
    }
    return status;
}

static OSStatus sr_find_driver(AudioObjectID *driver) {
    OSStatus status = sr_translate(kAudioObjectSystemObject,
                                   kAudioHardwarePropertyTranslateBundleIDToPlugIn,
                                   CFSTR("io.soundrouter.driver"), driver);
    if (status == noErr && *driver == kAudioObjectUnknown) {
        return kAudioHardwareBadObjectError;
    }
    return status;
}

int sr_driver_present(void) {
    AudioObjectID driver;
    return sr_find_driver(&driver) == noErr;
}

int sr_driver_format_version(void) {
    AudioObjectID driver;
    if (sr_find_driver(&driver) != noErr) {
        return 0;
    }
    AudioObjectPropertyAddress address = sr_address(SRBoardFormats, kAudioObjectPropertyScopeGlobal);
    return AudioObjectHasProperty(driver, &address) ? 2 : 1;
}

static bool sr_default_format(sr_format format) {
    return format.sample_rate == 48000 && format.buffer_frames == 512;
}

int32_t sr_publish(const uint64_t *ids, const char *const *names,
                   const uint32_t *channels, const sr_format *formats, size_t count) {
    if (count && (!ids || !names || !channels || !formats)) {
        return kAudioHardwareIllegalOperationError;
    }
    AudioObjectID driver;
    OSStatus status = sr_find_driver(&driver);
    if (status != noErr) {
        return status;
    }

    @autoreleasepool {
        __attribute__((objc_precise_lifetime)) NSMutableArray *board = [NSMutableArray arrayWithCapacity:count];
        NSArray *current = nil;
        for (size_t i = 0; i < count; i++) {
            NSString *identifier = [NSString stringWithFormat:@"%llu", (unsigned long long)ids[i]];
            if (!names[i]) {
                if (!current) {
                    CFPropertyListRef stored = NULL;
                    status = sr_get(driver, SRBoard, kAudioObjectPropertyScopeGlobal, sizeof(stored), &stored);
                    current = CFBridgingRelease(stored);
                    if (status != noErr) {
                        return status;
                    }
                    if (![current isKindOfClass:NSArray.class]) {
                        return kAudioHardwareIllegalOperationError;
                    }
                }
                for (NSDictionary *entry in current) {
                    if ([entry[@"id"] isEqualToString:identifier]) {
                        [board addObject:entry];
                        break;
                    }
                }
                continue;
            }
            NSString *name = [NSString stringWithUTF8String:names[i]];
            if (!name) {
                return kAudioHardwareIllegalOperationError;
            }
            const sr_format format = formats[i];
            if (sr_default_format(format)) {
                [board addObject:@{@"id": identifier, @"name": name, @"channels": @(channels[i])}];
            } else {
                [board addObject:@{@"id": identifier, @"name": name, @"channels": @(channels[i]),
                                   @"sample_rate": @(format.sample_rate), @"buffer_frames": @(format.buffer_frames)}];
            }
        }

        AudioObjectPropertyAddress address = sr_address(SRBoard, kAudioObjectPropertyScopeGlobal);
        CFPropertyListRef list = (__bridge CFPropertyListRef)board;
        return AudioObjectSetPropertyData(driver, &address, 0, NULL, sizeof(list), &list);
    }
}

static OSStatus sr_find_endpoint(uint64_t id, bool engine, AudioObjectID *device) {
    @autoreleasepool {
        NSString *uid = [NSString stringWithFormat:@"io.soundrouter.%s.%llu",
                         engine ? "engine" : "device", (unsigned long long)id];
        CFStringRef key = (__bridge CFStringRef)uid;
        OSStatus status = sr_translate(kAudioObjectSystemObject,
                                       kAudioHardwarePropertyTranslateUIDToDevice, key, device);
        if (engine && (status != noErr || *device == kAudioObjectUnknown)) {
            AudioObjectID driver;
            OSStatus lookup = sr_find_driver(&driver);
            if (lookup != noErr) {
                return status != noErr ? status : lookup;
            }
            status = sr_translate(driver, kAudioPlugInPropertyTranslateUIDToDevice, key, device);
        }
        return status == noErr && *device == kAudioObjectUnknown ? kAudioHardwareBadDeviceError : status;
    }
}

static OSStatus sr_find_stream(AudioObjectID device, AudioObjectPropertyScope scope,
                              AudioStreamID *stream) {
    // This bridge accepts a single interleaved stream in the selected direction.
    return sr_get(device, kAudioDevicePropertyStreams, scope, sizeof(*stream), stream);
}

static OSStatus sr_stream_format(AudioObjectID device, AudioObjectPropertyScope scope,
                                 AudioStreamBasicDescription *format) {
    AudioStreamID stream;
    OSStatus status = sr_find_stream(device, scope, &stream);
    if (status != noErr) {
        return status;
    }
    return sr_get(stream, kAudioStreamPropertyVirtualFormat, kAudioObjectPropertyScopeGlobal,
                  sizeof(*format), format);
}

static bool sr_is_float_interleaved(const AudioStreamBasicDescription *format, UInt32 channels) {
    const AudioFormatFlags layout = kAudioFormatFlagIsFloat | kAudioFormatFlagIsBigEndian |
                                    kAudioFormatFlagIsSignedInteger | kAudioFormatFlagIsNonInterleaved;
    UInt32 frame_bytes = channels * sizeof(float);
    return format->mFormatID == kAudioFormatLinearPCM &&
           (format->mFormatFlags & layout) == (kAudioFormatFlagIsFloat | kAudioFormatFlagsNativeEndian) &&
           format->mChannelsPerFrame == channels && format->mBitsPerChannel == 32 &&
           format->mFramesPerPacket == 1 && format->mBytesPerFrame == frame_bytes &&
           format->mBytesPerPacket == frame_bytes;
}

typedef struct {
    char *text;
    size_t capacity;
} SRDiagnostic;

static OSStatus sr_error(SRDiagnostic diagnostic, OSStatus status, const char *message, ...) {
    if (diagnostic.text && diagnostic.capacity) {
        va_list arguments;
        va_start(arguments, message);
        vsnprintf(diagnostic.text, diagnostic.capacity, message, arguments);
        va_end(arguments);
        size_t used = strlen(diagnostic.text);
        snprintf(diagnostic.text + used, diagnostic.capacity - used, " (Core Audio %d).", status);
    }
    return status;
}

static const char *sr_endpoint_name(bool engine) {
    return engine ? "Hidden endpoint" : "Public endpoint";
}

static OSStatus sr_check_device(AudioObjectID device, bool engine, sr_format target,
                                OSStatus mismatch, SRDiagnostic diagnostic) {
    const char *label = sr_endpoint_name(engine);
    Float64 rate;
    OSStatus status = sr_get(device, kAudioDevicePropertyNominalSampleRate, kAudioObjectPropertyScopeGlobal,
                            sizeof(rate), &rate);
    if (status != noErr) {
        return sr_error(diagnostic, status, "%s nominal sample rate could not be read", label);
    }
    if (rate != target.sample_rate) {
        return sr_error(diagnostic, mismatch, "%s is at %g Hz, requested %u Hz", label, rate, target.sample_rate);
    }
    UInt32 latency;
    status = sr_get(device, kAudioDevicePropertyLatency, kAudioObjectPropertyScopeInput,
                    sizeof(latency), &latency);
    if (status != noErr) {
        return sr_error(diagnostic, status, "%s input latency could not be read", label);
    }
    if (latency != 2 * target.buffer_frames) {
        return sr_error(diagnostic, mismatch, "%s reports %u frames of bridge latency, expected %u",
                        label, latency, 2 * target.buffer_frames);
    }
    return noErr;
}

static OSStatus sr_check_stream(AudioObjectID device, bool engine, AudioObjectPropertyScope scope,
                                UInt32 channels, sr_format target, OSStatus mismatch,
                                SRDiagnostic diagnostic) {
    const char *label = sr_endpoint_name(engine);
    const char *direction = scope == kAudioObjectPropertyScopeInput ? "input" : "output";
    AudioStreamID stream;
    OSStatus status = sr_find_stream(device, scope, &stream);
    if (status != noErr) {
        return sr_error(diagnostic, status, "%s %s stream could not be found", label, direction);
    }
    const AudioObjectPropertySelector selectors[] = {kAudioStreamPropertyVirtualFormat, kAudioStreamPropertyPhysicalFormat};
    const char *const kinds[] = {"client", "physical"};
    for (size_t i = 0; i < 2; ++i) {
        AudioStreamBasicDescription format;
        status = sr_get(stream, selectors[i], kAudioObjectPropertyScopeGlobal, sizeof(format), &format);
        if (status != noErr) {
            return sr_error(diagnostic, status, "%s %s %s format could not be read", label, direction, kinds[i]);
        }
        if (format.mSampleRate != target.sample_rate || !sr_is_float_interleaved(&format, channels)) {
            return sr_error(diagnostic, mismatch,
                "%s %s %s format is %g Hz, %u channels, %u bits (flags 0x%x), expected %u Hz and %u interleaved Float32 channels",
                label, direction, kinds[i], format.mSampleRate, format.mChannelsPerFrame,
                format.mBitsPerChannel, format.mFormatFlags, target.sample_rate, channels);
        }
    }
    return noErr;
}

static OSStatus sr_read_buffer(AudioObjectID device, bool engine, UInt32 *frames,
                               SRDiagnostic diagnostic) {
    OSStatus status = sr_get(device, kAudioDevicePropertyBufferFrameSize, kAudioObjectPropertyScopeGlobal,
                            sizeof(*frames), frames);
    return status == noErr ? status : sr_error(diagnostic, status, "%s buffer frame size could not be read",
                                               sr_endpoint_name(engine));
}

static OSStatus sr_buffer_mismatch(SRDiagnostic diagnostic, bool engine, UInt32 actual, UInt32 target) {
    return sr_error(diagnostic, kAudioDeviceUnsupportedFormatError, "%s reports a %u-frame buffer, requested %u frames",
                    sr_endpoint_name(engine), actual, target);
}

static OSStatus sr_prepare_buffer(AudioObjectID device, bool engine, UInt32 target, UInt32 *previous,
                                  SRDiagnostic diagnostic) {
    OSStatus status = sr_read_buffer(device, engine, previous, diagnostic);
    if (status != noErr || *previous == target) {
        return status;
    }
    const char *label = sr_endpoint_name(engine);
    AudioValueRange range;
    status = sr_get(device, kAudioDevicePropertyBufferFrameSizeRange, kAudioObjectPropertyScopeGlobal,
                    sizeof(range), &range);
    if (status != noErr) {
        return sr_error(diagnostic, status, "%s supported buffer range could not be read", label);
    }
    if (!(target >= range.mMinimum && target <= range.mMaximum)) {
        return sr_error(diagnostic, kAudioDeviceUnsupportedFormatError,
                        "%s supports buffers from %g to %g frames, requested %u frames",
                        label, range.mMinimum, range.mMaximum, target);
    }
    AudioObjectPropertyAddress address = sr_address(kAudioDevicePropertyBufferFrameSize, kAudioObjectPropertyScopeGlobal);
    Boolean settable = false;
    status = AudioObjectIsPropertySettable(device, &address, &settable);
    if (status != noErr) {
        return sr_error(diagnostic, status, "%s buffer size control could not be queried", label);
    }
    if (!settable) {
        return sr_error(diagnostic, kAudioHardwareUnsupportedOperationError,
                        "%s buffer is fixed at %u frames, requested %u frames", label, *previous, target);
    }
    return noErr;
}

static OSStatus sr_write_buffer(AudioObjectID device, UInt32 frames) {
    // HAL owns the actual I/O buffer for an AudioServerPlugIn device.
    AudioObjectPropertyAddress address = sr_address(kAudioDevicePropertyBufferFrameSize, kAudioObjectPropertyScopeGlobal);
    return AudioObjectSetPropertyData(device, &address, 0, NULL, sizeof(frames), &frames);
}

int32_t sr_configure_device(uint64_t id, uint32_t channels, sr_format target,
                            char *error, size_t capacity) {
    const SRDiagnostic diagnostic = {error, capacity};
    AudioObjectID devices[2];
    UInt32 previous[2];
    for (size_t i = 0; i < 2; ++i) {
        OSStatus status = sr_find_endpoint(id, i != 0, &devices[i]);
        if (status != noErr) {
            return sr_error(diagnostic, status, "%s is unavailable", sr_endpoint_name(i != 0));
        }
        // A manifest write can precede discovery of the replacement generation.
        status = sr_check_device(devices[i], i != 0, target, kAudioHardwareNotReadyError, diagnostic);
        if (status != noErr) {
            return status;
        }
        const AudioObjectPropertyScope scopes[] = {kAudioObjectPropertyScopeInput, kAudioObjectPropertyScopeOutput};
        for (size_t direction = 0; direction < 2; ++direction) {
            status = sr_check_stream(devices[i], i != 0, scopes[direction], channels, target,
                                     kAudioHardwareNotReadyError, diagnostic);
            if (status != noErr) {
                return status;
            }
        }
        status = sr_prepare_buffer(devices[i], i != 0, target.buffer_frames, &previous[i], diagnostic);
        if (status != noErr) {
            return status;
        }
    }

    bool written[2] = {false, false};
    OSStatus status = noErr;
    for (size_t i = 0; i < 2; ++i) {
        if (previous[i] != target.buffer_frames) {
            status = sr_write_buffer(devices[i], target.buffer_frames);
            if (status != noErr) {
                sr_error(diagnostic, status, "%s rejected a %u-frame buffer", sr_endpoint_name(i != 0), target.buffer_frames);
                goto rollback;
            }
            written[i] = true;
        }
    }
    for (size_t i = 0; i < 2; ++i) {
        UInt32 frames;
        for (unsigned attempt = 0; ; ++attempt) {
            status = sr_read_buffer(devices[i], i != 0, &frames, diagnostic);
            if (status != noErr) {
                goto rollback;
            }
            if (frames == target.buffer_frames) {
                break;
            }
            if (!written[i] || attempt == 5) {
                status = sr_buffer_mismatch(diagnostic, i != 0, frames, target.buffer_frames);
                goto rollback;
            }
            const struct timespec pause = {.tv_nsec = 10000000};
            nanosleep(&pause, NULL);
        }
    }
    return noErr;

rollback:
    for (size_t i = 2; i-- > 0;) {
        if (written[i]) {
            OSStatus restored = sr_write_buffer(devices[i], previous[i]);
            if (restored != noErr && error && capacity) {
                size_t used = strlen(error);
                snprintf(error + used, capacity - used, " %s could not restore %u frames (Core Audio %d).",
                         sr_endpoint_name(i != 0), previous[i], restored);
            }
        }
    }
    return status;
}

// A copied HAL IO block retains this context even if the device disappears
// during teardown. The gate serializes user callbacks and lets close drain one.
enum { SRInCallback = 1, SRClosed = 2 };

@interface SRStream : NSObject {
@public
    AudioObjectID device;
    AudioObjectID tap;
    AudioDeviceIOProcID proc;
    AudioObjectPropertyListenerBlock process_listener;
    bool start_attempted;
    _Atomic(uint32_t) gate;
    sr_io_callback callback;
    void *user;
    UInt32 channels;
    bool is_input;
}
@end

@implementation SRStream
- (instancetype)init {
    self = [super init];
    if (self) {
        atomic_init(&gate, 0);
    }
    return self;
}
@end

static void sr_io(__unsafe_unretained SRStream *io, const AudioBufferList *input, AudioBufferList *output) {
    uint32_t idle = 0;
    if (!atomic_compare_exchange_strong_explicit(&io->gate, &idle, SRInCallback,
                                                  memory_order_acquire, memory_order_relaxed)) {
        return;
    }

    const AudioBufferList *buffers = io->is_input ? input : output;
    if (buffers && buffers->mNumberBuffers == 1) {
        const AudioBuffer *buffer = &buffers->mBuffers[0];
        UInt32 stride = io->channels * sizeof(float);
        if (buffer->mData && buffer->mNumberChannels == io->channels &&
            buffer->mDataByteSize && buffer->mDataByteSize % stride == 0) {
            // HAL zeroes active output buffers before invoking the IOProc.
            io->callback(io->user, io->is_input ? buffer->mData : NULL,
                         io->is_input ? NULL : buffer->mData, buffer->mDataByteSize / stride);
        }
    }

    atomic_fetch_sub_explicit(&io->gate, SRInCallback, memory_order_release);
}

static OSStatus sr_register(SRStream *io, bool is_input, UInt32 channels,
                            sr_io_callback callback, void *user) {
    io->is_input = is_input;
    io->channels = channels;
    io->callback = callback;
    io->user = user;
    return AudioDeviceCreateIOProcIDWithBlock(&io->proc, io->device, NULL,
        ^(const AudioTimeStamp *now, const AudioBufferList *input, const AudioTimeStamp *input_time,
          AudioBufferList *output, const AudioTimeStamp *output_time) {
            (void)now;
            (void)input_time;
            (void)output_time;
            sr_io(io, input, output);
        });
}

static OSStatus sr_set_stream_usage(SRStream *stream, AudioObjectPropertyScope scope, bool use) {
    AudioObjectPropertyAddress streams = sr_address(kAudioDevicePropertyStreams, scope);
    UInt32 size = 0;
    OSStatus status = AudioObjectGetPropertyDataSize(stream->device, &streams, 0, NULL, &size);
    if (status != noErr) {
        return status;
    }
    if (size % sizeof(AudioStreamID) != 0) {
        return kAudioHardwareBadPropertySizeError;
    }
    UInt32 count = size / sizeof(AudioStreamID);
    // The first direction was already validated as one stream.
    if (use && count != 1) {
        return kAudioDeviceUnsupportedFormatError;
    }
    if (count == 0) {
        return noErr;
    }
    size_t usage_size = offsetof(AudioHardwareIOProcStreamUsage, mStreamIsOn) + count * sizeof(UInt32);
    if (usage_size > UINT32_MAX) {
        return kAudioHardwareBadPropertySizeError;
    }
    AudioHardwareIOProcStreamUsage *usage = calloc(1, usage_size);
    if (!usage) {
        return kAudioHardwareUnspecifiedError;
    }
    usage->mIOProc = (void *)stream->proc;
    usage->mNumberStreams = count;
    usage->mStreamIsOn[0] = use;
    AudioObjectPropertyAddress address = sr_address(kAudioDevicePropertyIOProcStreamUsage, scope);
    status = AudioObjectSetPropertyData(stream->device, &address, 0, NULL, (UInt32)usage_size, usage);
    free(usage);
    return status;
}

static OSStatus sr_start(SRStream *stream) {
    stream->start_attempted = true;
    return AudioDeviceStart(stream->device, stream->proc);
}

static void sr_dispose(SRStream *stream) {
    atomic_fetch_or_explicit(&stream->gate, SRClosed, memory_order_acq_rel);
    if (stream->process_listener) {
        AudioObjectRemovePropertyListenerBlock(kAudioObjectSystemObject, &SRProcessList,
                                               dispatch_get_global_queue(QOS_CLASS_UTILITY, 0),
                                               stream->process_listener);
    }
    if (stream->proc) {
        if (stream->start_attempted) {
            AudioDeviceStop(stream->device, stream->proc);
        }
        AudioDeviceDestroyIOProcID(stream->device, stream->proc);
    }
    // HAL normally drains the IOProc. Also wait if teardown failed with a
    // Rust callback in flight.
    const struct timespec pause = {.tv_nsec = 1000000};
    while (atomic_load_explicit(&stream->gate, memory_order_acquire) != SRClosed) {
        nanosleep(&pause, NULL);
    }
    if (stream->tap != kAudioObjectUnknown) {
        if (stream->device != kAudioObjectUnknown) {
            AudioHardwareDestroyAggregateDevice(stream->device);
        }
        if (@available(macOS 14.4, *)) {
            AudioHardwareDestroyProcessTap(stream->tap);
        }
    }
}

void sr_close(void *opaque_handle) {
    if (opaque_handle) {
        SRStream *stream = (__bridge_transfer SRStream *)opaque_handle;
        sr_dispose(stream);
    }
}

int32_t sr_open_engine(uint64_t id, int is_input, uint32_t channels, sr_format target,
                       sr_io_callback callback, void *user, void **handle,
                       char *error, size_t capacity) {
    const SRDiagnostic diagnostic = {error, capacity};
    if (!handle) {
        return kAudioHardwareIllegalOperationError;
    }
    *handle = NULL;
    if (!callback || !channels || channels > UINT32_MAX / sizeof(float)) {
        return kAudioHardwareIllegalOperationError;
    }

    AudioObjectID device;
    OSStatus status = sr_find_endpoint(id, true, &device);
    if (status != noErr) {
        return sr_error(diagnostic, status, "Hidden endpoint is unavailable");
    }

    AudioObjectPropertyScope scope = is_input ? kAudioObjectPropertyScopeInput : kAudioObjectPropertyScopeOutput;
    AudioObjectPropertyScope other = is_input ? kAudioObjectPropertyScopeOutput : kAudioObjectPropertyScopeInput;
    status = sr_check_device(device, true, target, kAudioDeviceUnsupportedFormatError, diagnostic);
    if (status == noErr) {
        status = sr_check_stream(device, true, scope, channels, target, kAudioDeviceUnsupportedFormatError, diagnostic);
    }
    UInt32 frames;
    if (status == noErr) {
        status = sr_read_buffer(device, true, &frames, diagnostic);
    }
    if (status != noErr) {
        return status;
    }
    if (frames != target.buffer_frames) {
        return sr_buffer_mismatch(diagnostic, true, frames, target.buffer_frames);
    }

    SRStream *stream = [SRStream new];
    if (!stream) {
        return sr_error(diagnostic, kAudioHardwareUnspecifiedError, "Could not allocate an I/O stream");
    }
    stream->device = device;
    status = sr_register(stream, is_input != 0, channels, callback, user);
    if (status == noErr) {
        status = sr_set_stream_usage(stream, other, false);
    }
    if (status == noErr) {
        status = sr_set_stream_usage(stream, scope, true);
    }
    if (status == noErr) {
        status = sr_start(stream);
    }
    if (status != noErr) {
        sr_error(diagnostic, status, "Could not start hidden endpoint %s I/O", is_input ? "input" : "output");
    } else {
        // HAL can renegotiate its I/O buffer while starting the first client.
        status = sr_read_buffer(device, true, &frames, diagnostic);
        if (status == noErr && frames != target.buffer_frames) {
            status = sr_buffer_mismatch(diagnostic, true, frames, target.buffer_frames);
        }
    }
    if (status != noErr) {
        sr_dispose(stream);
        return status;
    }
    *handle = (__bridge_retained void *)stream;
    return noErr;
}

static OSStatus sr_get_processes(NSString *bundle_id, NSMutableSet<NSNumber *> *matches) {
    UInt32 size = 0;
    OSStatus status = AudioObjectGetPropertyDataSize(kAudioObjectSystemObject, &SRProcessList, 0, NULL, &size);
    if (status != noErr || size == 0) {
        return status;
    }
    AudioObjectID *processes = malloc(size);
    if (!processes) {
        return kAudioHardwareUnspecifiedError;
    }
    status = AudioObjectGetPropertyData(kAudioObjectSystemObject, &SRProcessList, 0, NULL, &size, processes);
    if (status == noErr) {
        for (size_t i = 0; i < size / sizeof(*processes); i++) {
            CFStringRef identifier = NULL;
            // A process can exit between reading the list and querying its ID.
            OSStatus query = sr_get(processes[i], kAudioProcessPropertyBundleID,
                                    kAudioObjectPropertyScopeGlobal, sizeof(identifier), &identifier);
            if (identifier) {
                if (query == noErr && [bundle_id isEqualToString:(__bridge NSString *)identifier]) {
                    [matches addObject:@(processes[i])];
                }
                CFRelease(identifier);
            }
        }
    }
    free(processes);
    return status;
}

static OSStatus sr_check_processes(NSString *bundle_id, NSSet<NSNumber *> *selected) {
    NSMutableSet<NSNumber *> *current = [NSMutableSet set];
    OSStatus status = sr_get_processes(bundle_id, current);
    if (status == noErr && ![current isEqualToSet:selected]) {
        return kAudioHardwareNotReadyError;
    }
    return status;
}

static OSStatus sr_watch_processes(SRStream *stream, NSString *bundle_id, NSSet<NSNumber *> *selected) {
    __weak SRStream *weak_stream = stream;
    AudioObjectPropertyListenerBlock listener = ^(UInt32 count, const AudioObjectPropertyAddress *addresses) {
        (void)count;
        (void)addresses;
        @autoreleasepool {
            SRStream *current = weak_stream;
            if (current && !(atomic_load_explicit(&current->gate, memory_order_relaxed) & SRClosed) &&
                sr_check_processes(bundle_id, selected) != noErr) {
                // A tap on the old objects can keep delivering silent frames.
                // Stop delivery so the mixer reopens it against the new objects.
                atomic_fetch_or_explicit(&current->gate, SRClosed, memory_order_acq_rel);
            }
        }
    };
    OSStatus status = AudioObjectAddPropertyListenerBlock(kAudioObjectSystemObject, &SRProcessList,
                                                          dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), listener);
    if (status != noErr) {
        return status;
    }
    stream->process_listener = listener;
    // Close the race between taking the initial snapshot and subscribing.
    return sr_check_processes(bundle_id, selected);
}

API_AVAILABLE(macos(14.4))
static OSStatus sr_open_tap(NSString *bundle_id, NSSet<NSNumber *> *processes, SRStream *stream,
                            sr_io_callback callback, void *user, uint32_t *sample_rate) {
    CATapDescription *tap = bundle_id ? [[CATapDescription alloc] initStereoMixdownOfProcesses:processes.allObjects]
                                      : [[CATapDescription alloc] initStereoGlobalTapButExcludeProcesses:processes.allObjects];
    tap.name = bundle_id ? @"cuttlefish Application Tap" : @"cuttlefish System Tap";
    tap.UUID = [NSUUID UUID];
    tap.privateTap = YES;
    tap.muteBehavior = CATapUnmuted;
    OSStatus status = AudioHardwareCreateProcessTap(tap, &stream->tap);
    if (status != noErr) {
        return status;
    }

    CFStringRef uid = NULL;
    status = sr_get(stream->tap, kAudioTapPropertyUID, kAudioObjectPropertyScopeGlobal,
                    sizeof(uid), &uid);
    if (status != noErr || !uid) {
        if (uid) {
            CFRelease(uid);
        }
        return status != noErr ? status : kAudioHardwareNotReadyError;
    }

    NSDictionary *aggregate = @{
        @kAudioAggregateDeviceNameKey: bundle_id ? @"cuttlefish Application Input" : @"cuttlefish System Input",
        @kAudioAggregateDeviceUIDKey: [@"io.soundrouter.tap." stringByAppendingString:NSUUID.UUID.UUIDString],
        @kAudioAggregateDeviceIsPrivateKey: @1,
        @kAudioAggregateDeviceTapAutoStartKey: @0,
        @kAudioAggregateDeviceTapListKey: @[@{
            @kAudioSubTapUIDKey: (__bridge NSString *)uid,
            @kAudioSubTapDriftCompensationKey: @1,
        }],
    };
    CFRelease(uid);
    status = AudioHardwareCreateAggregateDevice((__bridge CFDictionaryRef)aggregate, &stream->device);
    if (status != noErr) {
        return status;
    }

    AudioStreamBasicDescription format;
    status = sr_stream_format(stream->device, kAudioObjectPropertyScopeInput, &format);
    if (status != noErr) {
        return status;
    }
    // Use the aggregate's client-facing format, which describes the IO buffers.
    double rate = round(format.mSampleRate);
    if (!sr_is_float_interleaved(&format, 2) || !(rate >= 1 && rate <= UINT32_MAX)) {
        return kAudioDeviceUnsupportedFormatError;
    }
    status = sr_register(stream, true, 2, callback, user);
    if (status == noErr && bundle_id) {
        status = sr_watch_processes(stream, bundle_id, processes);
    }
    if (status == noErr) {
        status = sr_start(stream);
    }
    if (status == noErr) {
        *sample_rate = (uint32_t)rate;
    }
    return status;
}

int32_t sr_open_application(const char *bundle_id, sr_io_callback callback, void *user,
                            void **handle, uint32_t *sample_rate) {
    if (handle) {
        *handle = NULL;
    }
    if (sample_rate) {
        *sample_rate = 0;
    }
    if (!bundle_id || !callback || !handle || !sample_rate) {
        return kAudioHardwareIllegalOperationError;
    }
    if (@available(macOS 14.4, *)) {
        @autoreleasepool {
            NSString *identifier = [NSString stringWithUTF8String:bundle_id];
            if (!identifier.length) {
                return kAudioHardwareIllegalOperationError;
            }
            NSMutableSet<NSNumber *> *processes = [NSMutableSet set];
            OSStatus status = sr_get_processes(identifier, processes);
            if (status != noErr) {
                return status;
            }
            if (!processes.count) {
                return kAudioHardwareNotReadyError;
            }

            SRStream *stream = [SRStream new];
            if (!stream) {
                return kAudioHardwareUnspecifiedError;
            }
            status = sr_open_tap(identifier, [processes copy], stream, callback, user, sample_rate);
            if (status != noErr) {
                sr_dispose(stream);
                return status;
            }
            *handle = (__bridge_retained void *)stream;
            return noErr;
        }
    }
    return kAudioHardwareUnsupportedOperationError;
}

int sr_system_capture_available(void) {
    if (@available(macOS 14.4, *)) return 1;
    return 0;
}

int32_t sr_open_system(sr_io_callback callback, void *user, void **handle, uint32_t *sample_rate) {
    if (handle) *handle = NULL;
    if (sample_rate) *sample_rate = 0;
    if (!callback || !handle || !sample_rate) return kAudioHardwareIllegalOperationError;
    if (@available(macOS 14.4, *)) {
        @autoreleasepool {
            pid_t pid = getpid();
            AudioObjectPropertyAddress address = sr_address(kAudioHardwarePropertyTranslatePIDToProcessObject, kAudioObjectPropertyScopeGlobal);
            AudioObjectID process = kAudioObjectUnknown;
            UInt32 size = sizeof(process);
            OSStatus status = AudioObjectGetPropertyData(kAudioObjectSystemObject, &address, sizeof(pid), &pid, &size, &process);
            if (status != noErr) return status;
            if (size != sizeof(process) || process == kAudioObjectUnknown) return kAudioHardwareNotReadyError;
            SRStream *stream = [SRStream new];
            if (!stream) return kAudioHardwareUnspecifiedError;
            status = sr_open_tap(nil, [NSSet setWithObject:@(process)], stream, callback, user, sample_rate);
            if (status != noErr) { sr_dispose(stream); return status; }
            *handle = (__bridge_retained void *)stream;
            return noErr;
        }
    }
    return kAudioHardwareUnsupportedOperationError;
}

int32_t sr_device_volume(const char *uid, int input, const float *requested, float *actual, int *writable) {
    if (!uid || !actual || !writable || (requested && (!isfinite(*requested) || *requested < 0 || *requested > 1))) return kAudioHardwareIllegalOperationError;
    @autoreleasepool {
        AudioObjectID dev = kAudioObjectUnknown;
        NSString *name = [NSString stringWithUTF8String:uid]; if (!name) return kAudioHardwareBadDeviceError;
        OSStatus status = sr_translate(kAudioObjectSystemObject, kAudioHardwarePropertyTranslateUIDToDevice, (__bridge CFStringRef)name, &dev);
        if (status || !dev) return status ? status : kAudioHardwareBadDeviceError;
        AudioObjectPropertyAddress a = sr_address(kAudioHardwareServiceDeviceProperty_VirtualMainVolume, input ? kAudioObjectPropertyScopeInput : kAudioObjectPropertyScopeOutput);
        if (!AudioObjectHasProperty(dev, &a)) a.mSelector = kAudioDevicePropertyVolumeScalar;
        if (!AudioObjectHasProperty(dev, &a)) return kAudioHardwareUnknownPropertyError;
        Boolean settable = false;
        status = AudioObjectIsPropertySettable(dev, &a, &settable); *writable = (status == noErr && settable);
        if (requested) {
            if (!*writable) return kAudioHardwareIllegalOperationError;
            status = AudioObjectSetPropertyData(dev, &a, 0, NULL, sizeof(*requested), requested); if (status) return status;
        }
        return sr_get(dev,a.mSelector,a.mScope,sizeof(*actual),actual);
    }
}

static NSString *sr_app_icon(NSRunningApplication *app) {
    NSImage *icon = app.icon; if (!icon) return nil;
    NSBitmapImageRep *bitmap = [[NSBitmapImageRep alloc] initWithBitmapDataPlanes:NULL pixelsWide:32 pixelsHigh:32 bitsPerSample:8 samplesPerPixel:4 hasAlpha:YES isPlanar:NO colorSpaceName:NSDeviceRGBColorSpace bytesPerRow:0 bitsPerPixel:0];
    if (!bitmap) return nil;
    NSGraphicsContext *ctx = [NSGraphicsContext graphicsContextWithBitmapImageRep:bitmap]; if (!ctx) return nil;
    [NSGraphicsContext saveGraphicsState]; [NSGraphicsContext setCurrentContext:ctx];
    [icon drawInRect:NSMakeRect(0,0,32,32) fromRect:NSZeroRect operation:NSCompositingOperationCopy fraction:1];
    [NSGraphicsContext restoreGraphicsState];
    NSData *png = [bitmap representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
    return png ? [@"data:image/png;base64," stringByAppendingString:[png base64EncodedStringWithOptions:0]] : nil;
}

void sr_list_apps(void (*visit)(void *user, const char *id, const char *name, const char *icon), void *user) {
    if (!visit) {
        return;
    }
    @autoreleasepool {
        NSMutableSet<NSString *> *seen = [NSMutableSet set];
        for (NSRunningApplication *app in NSWorkspace.sharedWorkspace.runningApplications) {
            if (app.activationPolicy != NSApplicationActivationPolicyRegular || app.terminated) {
                continue;
            }
            NSString *identifier = app.bundleIdentifier;
            if (identifier.length && ![seen containsObject:identifier]) {
                [seen addObject:identifier];
                NSString *name = app.localizedName;
                visit(user, identifier.UTF8String, (name.length ? name : identifier).UTF8String, sr_app_icon(app).UTF8String);
            }
        }
    }
}
