#include "../core_audio.h"

#include <CoreAudio/AudioHardware.h>
#include <Availability.h>
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static void receive(void *user, const float *in, float *out, uint32_t frames) {
    (void)user;
    (void)in;
    (void)out;
    (void)frames;
    abort(); // The smoke test never starts an IOProc.
}

static void visit(void *user, const char *id, const char *name, const char *icon) {
    if (icon) assert(strncmp(icon,"data:image/png;base64,",22)==0);
    assert(id && *id && name && *name);
    ++*(unsigned *)user;
}

static unsigned check_device_lookup(void) {
    const AudioObjectPropertyAddress devices = {
        kAudioHardwarePropertyDevices, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain,
    };
    const AudioObjectPropertyAddress uid = {
        kAudioDevicePropertyDeviceUID, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain,
    };
    const AudioObjectPropertyAddress translate = {
        kAudioHardwarePropertyTranslateUIDToDevice, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain,
    };
    UInt32 bytes = 0;
    assert(AudioObjectGetPropertyDataSize(kAudioObjectSystemObject, &devices, 0, NULL, &bytes) == noErr);
    if (!bytes) {
        return 0;
    }
    AudioObjectID *ids = malloc(bytes);
    assert(ids);
    assert(AudioObjectGetPropertyData(kAudioObjectSystemObject, &devices, 0, NULL, &bytes, ids) == noErr);
    unsigned checked = 0;
    for (UInt32 i = 0; i < bytes / sizeof(*ids); i++) {
        CFStringRef value = NULL;
        UInt32 length = sizeof(value);
        if (AudioObjectGetPropertyData(ids[i], &uid, 0, NULL, &length, &value) == noErr && value) {
            AudioObjectID result = kAudioObjectUnknown;
            length = sizeof(result);
            OSStatus status = AudioObjectGetPropertyData(kAudioObjectSystemObject, &translate,
                                                         sizeof(value), &value, &length, &result);
            CFRelease(value);
            assert(status == noErr && result == ids[i]);
            checked++;
        }
    }
    free(ids);
    return checked;
}

int main(void) {
    unsigned devices = check_device_lookup(), apps = 0;
    sr_list_apps(visit, &apps);
    if (__builtin_available(macOS 14.4, *)) {
        void *handle = (void *)1;
        uint32_t rate = 1;
        OSStatus status = sr_open_application("io.soundrouter.native.check.no-such-app", receive,
                                               NULL, &handle, &rate);
        assert(status == kAudioHardwareNotReadyError && !handle && !rate);
    }
    printf("OK: HAL read-only UID round trips for %u devices, %u apps enumerated, virtual driver %s\n",
           devices, apps, sr_driver_present() ? "present" : "absent");
}
