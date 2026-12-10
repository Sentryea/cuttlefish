#include <CoreAudio/AudioHardware.h>
#include <CoreAudio/AudioServerPlugIn.h>
#include <CoreFoundation/CFPlugInCOM.h>
#include <mach/mach_time.h>

#include <algorithm>
#include <array>
#include <atomic>
#include <cassert>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <initializer_list>
#include <limits>
#include <memory>
#include <thread>
#include <vector>

namespace {

constexpr AudioObjectPropertySelector kBoards = 'srbd';
constexpr AudioObjectPropertySelector kBoardFormats = 'srfm';
constexpr auto kPlugin = kAudioObjectPlugInObject;
constexpr auto kGlobal = kAudioObjectPropertyScopeGlobal;
constexpr auto kInput = kAudioObjectPropertyScopeInput;
constexpr auto kOutput = kAudioObjectPropertyScopeOutput;

struct ReleaseCF {
    void operator()(CFTypeRef value) const { CFRelease(value); }
};
using CFValue = std::unique_ptr<const void, ReleaseCF>;

AudioObjectPropertyAddress addr(AudioObjectPropertySelector selector,
                                 AudioObjectPropertyScope scope = kGlobal) {
    return {selector, scope, kAudioObjectPropertyElementMain};
}

CFValue number(SInt32 n) { return CFValue(CFNumberCreate(nullptr, kCFNumberSInt32Type, &n)); }

CFValue dictionary(CFTypeRef id, CFTypeRef name, CFTypeRef channels,
                   CFTypeRef rate = nullptr, CFTypeRef frames = nullptr) {
    const void* keys[] = {CFSTR("id"), CFSTR("name"), CFSTR("channels"),
                          CFSTR("sample_rate"), CFSTR("buffer_frames")};
    const void* values[] = {id, name, channels, rate, frames};
    return CFValue(CFDictionaryCreate(nullptr, keys, values, rate ? (frames ? 5 : 4) : 3,
                                     &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks));
}

struct Entry {
    CFStringRef id;
    CFStringRef name;
    SInt32 channels;
    SInt32 sampleRate = 0;
    SInt32 bufferFrames = 0;
};

CFValue manifest(std::initializer_list<Entry> entries) {
    auto array = CFArrayCreateMutable(nullptr, 0, &kCFTypeArrayCallBacks);
    for (const auto& entry : entries) {
        const auto rate = entry.sampleRate ? number(entry.sampleRate) : CFValue{};
        const auto frames = entry.bufferFrames ? number(entry.bufferFrames) : CFValue{};
        const auto item = dictionary(entry.id, entry.name, number(entry.channels).get(), rate.get(), frames.get());
        CFArrayAppendValue(array, item.get());
    }
    return CFValue(array);
}

class Driver {
public:
    explicit Driver(const char* path) {
        CFValue url(CFURLCreateFromFileSystemRepresentation(nullptr, reinterpret_cast<const UInt8*>(path),
                                                            std::strlen(path), true));
        assert(url);
        const auto plugin = CFPlugInCreate(nullptr, static_cast<CFURLRef>(url.get()));
        assert(plugin);
        plugin_.reset(plugin);
        assert(CFEqual(CFBundleGetIdentifier(CFPlugInGetBundle(plugin)), CFSTR("io.soundrouter.driver")));
        CFValue factories(CFPlugInFindFactoriesForPlugInTypeInPlugIn(kAudioServerPlugInTypeUUID, plugin));
        assert(factories && CFArrayGetCount(static_cast<CFArrayRef>(factories.get())) == 1);
        const auto factory = static_cast<CFUUIDRef>(CFArrayGetValueAtIndex(static_cast<CFArrayRef>(factories.get()), 0));
        const auto instance = static_cast<AudioServerPlugInDriverRef>(
            CFPlugInInstanceCreate(nullptr, factory, kAudioServerPlugInTypeUUID));
        assert(instance);
        LPVOID interface = nullptr;
        assert((*instance)->QueryInterface(instance, CFUUIDGetUUIDBytes(kAudioServerPlugInTypeUUID),
                                           &interface) == E_NOINTERFACE && interface == nullptr);
        assert((*instance)->QueryInterface(instance, CFUUIDGetUUIDBytes(kAudioServerPlugInDriverInterfaceUUID),
                                           &interface) == S_OK && interface == instance);
        ref = static_cast<AudioServerPlugInDriverRef>(interface);
        assert((*instance)->Release(instance) == 1);
    }

    ~Driver() { assert(api()->Release(ref) == 0); }

    AudioServerPlugInDriverInterface* api() const { return *ref; }
    AudioServerPlugInDriverRef ref;

private:
    CFValue plugin_;
};

template <typename T>
T get(const Driver& driver, AudioObjectID object, AudioObjectPropertySelector selector,
      AudioObjectPropertyScope scope = kGlobal, UInt32 qualifierSize = 0, const void* qualifier = nullptr) {
    const auto key = addr(selector, scope);
    UInt32 size = 0;
    assert(driver.api()->HasProperty(driver.ref, object, 123, &key));
    assert(driver.api()->GetPropertyDataSize(driver.ref, object, 123, &key, qualifierSize,
                                            qualifier, &size) == noErr && size == sizeof(T));
    T value{};
    UInt32 actual = 0;
    assert(driver.api()->GetPropertyData(driver.ref, object, 123, &key, qualifierSize, qualifier,
                                       size, &actual, &value) == noErr && actual == sizeof(T));
    return value;
}

std::vector<AudioObjectID> list(const Driver& driver, AudioObjectID object,
                                AudioObjectPropertySelector selector, AudioObjectPropertyScope scope = kGlobal) {
    const auto key = addr(selector, scope);
    UInt32 size = 0;
    assert(driver.api()->GetPropertyDataSize(driver.ref, object, 0, &key, 0, nullptr, &size) == noErr);
    assert(size % sizeof(AudioObjectID) == 0);
    std::vector<AudioObjectID> ids(size / sizeof(AudioObjectID));
    AudioObjectID unused;
    UInt32 actual = 0;
    assert(driver.api()->GetPropertyData(driver.ref, object, 0, &key, 0, nullptr, size, &actual,
                                       size ? ids.data() : &unused) == noErr && actual == size);
    return ids;
}

OSStatus publish(const Driver& driver, CFPropertyListRef data) {
    const auto key = addr(kBoards);
    return driver.api()->SetPropertyData(driver.ref, kPlugin, 123, &key, 0, nullptr, sizeof(data), &data);
}

AudioObjectID translate(const Driver& driver, CFStringRef uid) {
    return get<AudioObjectID>(driver, kPlugin, kAudioPlugInPropertyTranslateUIDToDevice,
                             kGlobal, sizeof(uid), &uid);
}

CFValue read_manifest(const Driver& driver) {
    return CFValue(get<CFPropertyListRef>(driver, kPlugin, kBoards));
}

struct Notification {
    AudioObjectID id;
    AudioObjectPropertySelector selector;
};

struct Host {
    explicit Host(const Driver& driver) : driver(driver) { current = this; }

    static OSStatus changed(AudioServerPlugInHostRef host, AudioObjectID object, UInt32 count,
                            const AudioObjectPropertyAddress* addresses) {
        auto& self = *current;
        assert(host == &self.api);
        for (UInt32 i = 0; i < count; ++i) {
            const auto& address = addresses[i];
            assert(address.mScope == kGlobal && address.mElement == kAudioObjectPropertyElementMain);
            self.notifications.push_back({object, address.mSelector});
            if (address.mSelector == kAudioPlugInPropertyDeviceList) {
                // The host can immediately reenter GetPropertyData and see the new topology.
                const auto boards = read_manifest(self.driver);
                assert(list(self.driver, kPlugin, kAudioPlugInPropertyDeviceList).size() ==
                       2 * static_cast<size_t>(CFArrayGetCount(static_cast<CFArrayRef>(boards.get()))));
            }
        }
        return noErr;
    }

    static OSStatus read(AudioServerPlugInHostRef host, CFStringRef key, CFPropertyListRef* result) {
        auto& self = *current;
        assert(host == &self.api && CFEqual(key, CFSTR("boards-v1")));
        *result = self.storage ? CFRetain(self.storage.get()) : nullptr;
        ++self.reads;
        return noErr;
    }

    static OSStatus write(AudioServerPlugInHostRef host, CFStringRef key, CFPropertyListRef value) {
        auto& self = *current;
        assert(host == &self.api && CFEqual(key, CFSTR("boards-v1")));
        ++self.writes;
        if (self.failWrites) {
            return kAudioHardwareUnspecifiedError;
        }
        self.storage.reset(CFRetain(value));
        return noErr;
    }

    static OSStatus configure(AudioServerPlugInHostRef, AudioObjectID, UInt64, void*) {
        ++current->configurationRequests;
        return noErr;
    }

    size_t notified(AudioObjectID id, AudioObjectPropertySelector selector) const {
        return static_cast<size_t>(std::count_if(notifications.begin(), notifications.end(),
            [=](const auto& event) { return event.id == id && event.selector == selector; }));
    }

    inline static Host* current;
    const Driver& driver;
    AudioServerPlugInHostInterface api{changed, read, write, nullptr, configure};
    CFValue storage;
    std::vector<Notification> notifications;
    size_t reads = 0, writes = 0, configurationRequests = 0;
    bool failWrites = false;
};

struct Device {
    AudioObjectID id;
    AudioStreamID input;
    AudioStreamID output;
    UInt32 channels;
    UInt32 latency;
    Float64 rate;
};

Device verify_device(const Driver& driver, CFStringRef uid, CFStringRef name, UInt32 channels, bool hidden,
                     Float64 nominalRate = 48000, UInt32 bufferFrames = 512) {
    const auto id = translate(driver, uid);
    assert(id != kAudioObjectUnknown);
    assert(get<AudioClassID>(driver, id, kAudioObjectPropertyClass) == kAudioDeviceClassID);
    assert(get<AudioObjectID>(driver, id, kAudioObjectPropertyOwner) == kPlugin);
    assert(CFEqual(CFValue(get<CFStringRef>(driver, id, kAudioDevicePropertyDeviceUID)).get(), uid));
    assert(CFEqual(CFValue(get<CFStringRef>(driver, id, kAudioObjectPropertyName)).get(), name));
    assert(get<UInt32>(driver, id, kAudioDevicePropertyIsHidden) == hidden);
    assert(get<UInt32>(driver, id, kAudioDevicePropertyDeviceIsAlive) == 1);
    assert(get<UInt32>(driver, id, kAudioDevicePropertyTransportType) == kAudioDeviceTransportTypeVirtual);
    assert(get<Float64>(driver, id, kAudioDevicePropertyNominalSampleRate) == nominalRate);
    const auto rate = get<AudioValueRange>(driver, id, kAudioDevicePropertyAvailableNominalSampleRates);
    assert(rate.mMinimum == nominalRate && rate.mMaximum == nominalRate);
    assert(get<UInt32>(driver, id, kAudioDevicePropertyDeviceCanBeDefaultSystemDevice, kOutput) == !hidden);
    assert(get<UInt32>(driver, id, kAudioDevicePropertyZeroTimeStampPeriod) >= 10923);
    assert(get<UInt32>(driver, id, kAudioDevicePropertyClockDomain) != 0);
    Device result{id, 0, 0, channels, get<UInt32>(driver, id, kAudioDevicePropertyLatency, kInput), nominalRate};
    assert(result.latency == 2 * bufferFrames);
    assert(get<UInt32>(driver, id, kAudioDevicePropertyLatency, kOutput) == 0);
    for (const auto scope : {kInput, kOutput}) {
        const bool input = scope == kInput;
        assert(get<UInt32>(driver, id, kAudioDevicePropertyTransportType, scope) == kAudioDeviceTransportTypeVirtual);
        assert(get<UInt32>(driver, id, kAudioDevicePropertyDeviceCanBeDefaultDevice, scope) == !hidden);
        const auto streams = list(driver, id, kAudioDevicePropertyStreams, scope);
        assert(streams.size() == 1);
        const auto stream = streams.front();
        (input ? result.input : result.output) = stream;
        assert(get<AudioClassID>(driver, stream, kAudioObjectPropertyClass) == kAudioStreamClassID);
        assert(get<AudioObjectID>(driver, stream, kAudioObjectPropertyOwner) == id);
        assert(get<UInt32>(driver, stream, kAudioStreamPropertyDirection) == input);
        assert(get<UInt32>(driver, stream, kAudioStreamPropertyStartingChannel) == 1);
        assert(get<UInt32>(driver, stream, kAudioStreamPropertyIsActive) == 1);
        for (const auto selector : {kAudioStreamPropertyVirtualFormat, kAudioStreamPropertyPhysicalFormat}) {
            const auto format = get<AudioStreamBasicDescription>(driver, stream, selector);
            assert(format.mSampleRate == nominalRate && format.mChannelsPerFrame == channels);
            assert(format.mFormatID == kAudioFormatLinearPCM && format.mFormatFlags == kAudioFormatFlagsNativeFloatPacked);
            assert(format.mFramesPerPacket == 1 && format.mBitsPerChannel == 32);
            assert(format.mBytesPerFrame == sizeof(float) * channels && format.mBytesPerPacket == format.mBytesPerFrame);
        }
        for (const auto selector : {kAudioStreamPropertyAvailableVirtualFormats, kAudioStreamPropertyAvailablePhysicalFormats}) {
            const auto ranged = get<AudioStreamRangedDescription>(driver, stream, selector);
            assert(ranged.mFormat.mChannelsPerFrame == channels && ranged.mFormat.mSampleRate == nominalRate &&
                   ranged.mSampleRateRange.mMinimum == nominalRate && ranged.mSampleRateRange.mMaximum == nominalRate);
        }
        const auto layout = get<AudioBufferList>(driver, id, kAudioDevicePropertyStreamConfiguration, scope);
        assert(layout.mNumberBuffers == 1 && layout.mBuffers[0].mNumberChannels == channels && !layout.mBuffers[0].mData);
    }
    assert((list(driver, id, kAudioObjectPropertyOwnedObjects) == std::vector{result.input, result.output}));
    return result;
}

void start(const Driver& driver, const Device& device, UInt32 client) {
    const AudioServerPlugInClientInfo info{client, 123, true, CFSTR("io.soundrouter.mock")};
    assert(driver.api()->AddDeviceClient(driver.ref, device.id, &info) == noErr);
    assert(driver.api()->StartIO(driver.ref, device.id, client) == noErr);
    assert(get<UInt32>(driver, device.id, kAudioDevicePropertyDeviceIsRunning) == 1);
}

void stop(const Driver& driver, const Device& device, UInt32 client) {
    const AudioServerPlugInClientInfo info{client, 123, true, CFSTR("io.soundrouter.mock")};
    assert(driver.api()->StopIO(driver.ref, device.id, client) == noErr);
    assert(driver.api()->RemoveDeviceClient(driver.ref, device.id, &info) == noErr);
}

OSStatus transfer(const Driver& driver, const Device& device, bool read, double frame, UInt32 count,
                  float* data, AudioStreamID stream = kAudioObjectUnknown) {
    AudioServerPlugInIOCycleInfo cycle{};
    cycle.mNominalIOBufferFrameSize = device.latency / 2;
    const auto op = read ? kAudioServerPlugInIOOperationReadInput : kAudioServerPlugInIOOperationWriteMix;
    (read ? cycle.mInputTime : cycle.mOutputTime).mSampleTime = frame;
    (read ? cycle.mInputTime : cycle.mOutputTime).mFlags = kAudioTimeStampSampleTimeValid;
    if (stream == kAudioObjectUnknown) {
        stream = read ? device.input : device.output;
    }
    assert(driver.api()->BeginIOOperation(driver.ref, device.id, 0, op, count, &cycle) == noErr);
    const auto status = driver.api()->DoIOOperation(driver.ref, device.id, stream, 0, op, count, &cycle, data, nullptr);
    assert(driver.api()->EndIOOperation(driver.ref, device.id, 0, op, count, &cycle) == noErr);
    return status;
}

std::vector<float> signal(UInt32 frames, UInt32 channels, float sign) {
    std::vector<float> data(frames * channels);
    for (UInt32 frame = 0; frame < frames; ++frame) {
        for (UInt32 channel = 0; channel < channels; ++channel) {
            data[frame * channels + channel] = sign * static_cast<float>((frame * 13 + channel * 7) % 103 + 1) / 128;
        }
    }
    return data;
}

std::vector<float> capture(const Driver& driver, const Device& device, double sourceFrame, UInt32 frames) {
    std::vector<float> out(frames * device.channels, 42);
    assert(transfer(driver, device, true, sourceFrame + device.latency, frames, out.data()) == noErr);
    return out;
}

void silence(const std::vector<float>& data) {
    assert(std::all_of(data.begin(), data.end(), [](float sample) { return sample == 0; }));
}

void verify_clock(const Driver& driver, const Device& device, const Device& engine) {
    const auto period = get<UInt32>(driver, device.id, kAudioDevicePropertyZeroTimeStampPeriod);
    Float64 first = -1, second = -1;
    UInt64 time1 = 0, time2 = 0, seed1 = 0, seed2 = 0;
    assert(driver.api()->GetZeroTimeStamp(driver.ref, device.id, 123, &first, &time1, &seed1) == noErr);
    assert(driver.api()->GetZeroTimeStamp(driver.ref, engine.id, 456, &second, &time2, &seed2) == noErr);
    assert(time1 && time1 <= mach_absolute_time() && time2 >= time1 && time2 <= mach_absolute_time());
    assert(first >= 0 && second >= first && seed1 && seed1 == seed2);
    mach_timebase_info_data_t timebase;
    assert(mach_timebase_info(&timebase) == KERN_SUCCESS);
    if (second == first) {
        assert(time1 == time2);
        // Cross a real timestamp boundary rather than simply comparing two calls in the same period.
        const auto elapsed = (mach_absolute_time() - time1) * static_cast<double>(timebase.numer) / timebase.denom;
        const auto next = period * (1.0e9 / device.rate);
        if (elapsed < next) {
            std::this_thread::sleep_for(std::chrono::nanoseconds(static_cast<UInt64>(next - elapsed) + 1000000));
        }
        assert(driver.api()->GetZeroTimeStamp(driver.ref, engine.id, 456, &second, &time2, &seed2) == noErr);
    }
    assert(second >= first + period && seed1 == seed2);
    const auto seconds = static_cast<double>(time2 - time1) * timebase.numer / timebase.denom / 1e9;
    assert(std::abs(seconds - ((second - first) / device.rate)) < 1e-6);
}

void check_properties(const Driver& driver) {
    assert(CFEqual(CFValue(get<CFStringRef>(driver, kPlugin, kAudioObjectPropertyName)).get(),
                   CFSTR("cuttlefish Virtual Audio")));
    assert(CFEqual(CFValue(get<CFStringRef>(driver, kPlugin, kAudioPlugInPropertyBundleID)).get(),
                   CFSTR("io.soundrouter.driver")));
    assert(get<AudioClassID>(driver, kPlugin, kAudioObjectPropertyClass) == kAudioPlugInClassID);
    const auto info = get<std::array<AudioServerPlugInCustomPropertyInfo, 2>>(
        driver, kPlugin, kAudioObjectPropertyCustomPropertyInfoList);
    assert(info[0].mSelector == kBoards && info[1].mSelector == kBoardFormats);
    for (const auto& entry : info) {
        assert(entry.mPropertyDataType == kAudioServerPlugInCustomPropertyDataTypeCFPropertyList &&
               entry.mQualifierDataType == kAudioServerPlugInCustomPropertyDataTypeNone);
    }
    assert(get<CFBooleanRef>(driver, kPlugin, kBoardFormats) == kCFBooleanTrue);
    auto key = addr(kBoards);
    Boolean settable = false;
    assert(driver.api()->IsPropertySettable(driver.ref, kPlugin, 123, &key, &settable) == noErr && settable);
    key.mElement = 1;
    assert(!driver.api()->HasProperty(driver.ref, kPlugin, 123, &key));
    key = addr(kBoards, kInput);
    assert(!driver.api()->HasProperty(driver.ref, kPlugin, 123, &key));
}

void reject_invalid(const Driver& driver, const Host& host, CFPropertyListRef expected) {
    const auto notifications = host.notifications.size();
    const auto writes = host.writes;
    assert(publish(driver, nullptr) == kAudioHardwareIllegalOperationError);
    assert(publish(driver, CFSTR("not an array")) == kAudioHardwareIllegalOperationError);
    for (const auto id : {CFSTR("0"), CFSTR("01"), CFSTR("-1"), CFSTR("1x"), CFSTR("18446744073709551616")}) {
        assert(publish(driver, manifest({{id, CFSTR("Invalid"), 2}}).get()) == kAudioHardwareIllegalOperationError);
    }
    for (const auto channels : {0, 33}) {
        assert(publish(driver, manifest({{CFSTR("4"), CFSTR("Invalid"), channels}}).get()) == kAudioHardwareIllegalOperationError);
    }
    assert(publish(driver, manifest({{CFSTR("4"), CFSTR("One"), 2}, {CFSTR("4"), CFSTR("Duplicate"), 3}}).get()) ==
           kAudioHardwareIllegalOperationError);
    for (const auto item : {CFSTR("not a dictionary"), CFSTR("channels")}) {
        const void* value = item;
        const CFValue malformed(CFArrayCreate(nullptr, &value, 1, &kCFTypeArrayCallBacks));
        assert(publish(driver, malformed.get()) == kAudioHardwareIllegalOperationError);
    }
    const double nonInteger = 1.5;
    const CFValue fractional(CFNumberCreate(nullptr, kCFNumberDoubleType, &nonInteger));
    const auto intChannels = number(2);
    const CFValue rejected[] = {
        dictionary(number(4).get(), CFSTR("Incorrect UID type"), intChannels.get()),
        dictionary(CFSTR("4"), number(9).get(), intChannels.get()),
        dictionary(CFSTR("4"), CFSTR("Incorrect channel type"), CFSTR("2")),
        dictionary(CFSTR("4"), CFSTR("No fractional channels"), fractional.get()),
        dictionary(CFSTR("4"), CFSTR("No Boolean channels"), kCFBooleanTrue),
        dictionary(CFSTR("4"), CFSTR("Missing buffer"), intChannels.get(), number(44100).get()),
        dictionary(CFSTR("4"), CFSTR("No fractional rate"), intChannels.get(), fractional.get(), number(512).get()),
        dictionary(CFSTR("4"), CFSTR("No Boolean buffer"), intChannels.get(), number(96000).get(), kCFBooleanTrue),
    };
    for (const auto& invalid : rejected) {
        const void* item = invalid.get();
        const CFValue malformed(CFArrayCreate(nullptr, &item, 1, &kCFTypeArrayCallBacks));
        assert(publish(driver, malformed.get()) == kAudioHardwareIllegalOperationError);
    }
    for (const auto& invalid : {Entry{CFSTR("4"), CFSTR("Unsupported rate"), 2, 192000, 512},
                                Entry{CFSTR("4"), CFSTR("Unsupported buffer"), 2, 48000, 129}}) {
        assert(publish(driver, manifest({invalid}).get()) == kAudioDeviceUnsupportedFormatError);
    }
    const auto key = addr(kBoards);
    UInt32 actual = 0;
    CFPropertyListRef plist = nullptr;
    assert(driver.api()->GetPropertyData(driver.ref, kPlugin, 123, &key, 0, nullptr, 1,
                                       &actual, &plist) == kAudioHardwareBadPropertySizeError);
    assert(driver.api()->SetPropertyData(driver.ref, kPlugin, 123, &key, 1, &actual,
                                       sizeof(plist), &plist) == kAudioHardwareBadPropertySizeError);
    assert(driver.api()->SetPropertyData(driver.ref, kPlugin, 123, &key, 0, nullptr, 1,
                                       &plist) == kAudioHardwareBadPropertySizeError);
    assert(host.notifications.size() == notifications && host.writes == writes);
    assert(CFEqual(read_manifest(driver).get(), expected));
}

void change_formats(const Driver& driver, const Host& host, Device previous, Device previousEngine,
                    const Device& unaffected, const Device& unaffectedEngine,
                    double existingFrame, const std::vector<float>& existingSignal) {
    struct FormatCase { SInt32 rate, frames; bool legacy = false; };
    const FormatCase cases[] = {{44100, 128}, {96000, 128}, {96000, 1024}, {44100, 256}, {48000, 512, true}};
    constexpr double frame = 8187;
    for (const auto& setting : cases) {
        const auto next = manifest({{CFSTR("7"), CFSTR("Studio"), 1, setting.legacy ? 0 : setting.rate,
                                     setting.legacy ? 0 : setting.frames},
                                    {CFSTR("18446744073709551615"), CFSTR("V\u00e9rification"), 32}});
        const auto notifications = host.notified(kPlugin, kAudioPlugInPropertyDeviceList);
        assert(publish(driver, next.get()) == noErr);
        assert(host.notified(kPlugin, kAudioPlugInPropertyDeviceList) == notifications + 1);
        assert(CFEqual(host.storage.get(), next.get()));
        const auto device = verify_device(driver, CFSTR("io.soundrouter.device.7"), CFSTR("Studio"), 1, false,
                                          setting.rate, setting.frames);
        const auto engine = verify_device(driver, CFSTR("io.soundrouter.engine.7"), CFSTR("cuttlefish Engine"), 1, true,
                                         setting.rate, setting.frames);
        assert(device.id != previous.id && engine.id != previousEngine.id);
        const auto domain = get<UInt32>(driver, device.id, kAudioDevicePropertyClockDomain);
        assert(domain == get<UInt32>(driver, engine.id, kAudioDevicePropertyClockDomain));
        assert(domain != get<UInt32>(driver, unaffected.id, kAudioDevicePropertyClockDomain));
        start(driver, device, 61);
        start(driver, engine, 62);
        auto sent = signal(setting.frames, device.channels, 1);
        auto mixed = signal(setting.frames, engine.channels, -1);
        assert(transfer(driver, previous, false, frame, setting.frames, sent.data()) == kAudioHardwareBadObjectError);
        assert(transfer(driver, previousEngine, true, frame, setting.frames, sent.data()) == kAudioHardwareBadObjectError);
        silence(capture(driver, device, frame, setting.frames));
        silence(capture(driver, engine, frame, setting.frames));
        assert(transfer(driver, device, false, frame, setting.frames, sent.data()) == noErr);
        assert(transfer(driver, engine, false, frame, setting.frames, mixed.data()) == noErr);
        assert(capture(driver, device, frame, setting.frames) == mixed);
        assert(capture(driver, engine, frame, setting.frames) == sent);
        const auto delayed = capture(driver, engine, frame - 1, setting.frames + 1);
        assert(delayed.front() == 0 && std::equal(sent.begin(), sent.end(), delayed.begin() + 1));

        assert(translate(driver, CFSTR("io.soundrouter.engine.18446744073709551615")) == unaffectedEngine.id);
        assert(get<UInt32>(driver, unaffected.id, kAudioDevicePropertyDeviceIsRunning) == 1);
        assert(get<UInt32>(driver, unaffectedEngine.id, kAudioDevicePropertyDeviceIsRunning) == 1);
        assert(capture(driver, unaffectedEngine, existingFrame, existingSignal.size() / unaffected.channels) == existingSignal);
        if (setting.frames == 128) {
            verify_clock(driver, device, engine);
        }
        previous = device;
        previousEngine = engine;
    }
    stop(driver, previous, 61);
    stop(driver, previousEngine, 62);
    std::puts("PASS: active device format replacement, independent clocks, block transfer and unchanged second board");
}

void run(const Driver& driver, Host& host) {
    assert(driver.api()->Initialize(driver.ref, &host.api) == noErr && host.reads == 1);
    assert(host.notifications.empty() && host.writes == 0);
    check_properties(driver);
    const auto empty = manifest({});
    assert(CFEqual(read_manifest(driver).get(), empty.get()));
    assert(list(driver, kPlugin, kAudioPlugInPropertyDeviceList).empty());
    assert(publish(driver, empty.get()) == noErr && host.notifications.empty() && host.writes == 0);

    const auto initial = manifest({{CFSTR("7"), CFSTR("Broadcast"), 2},
                                   {CFSTR("18446744073709551615"), CFSTR("V\u00e9rification"), 32}});
    auto mutableArray = CFArrayCreateMutableCopy(nullptr, 0, static_cast<CFArrayRef>(initial.get()));
    const CFValue submitted(mutableArray);
    assert(publish(driver, submitted.get()) == noErr);
    CFArrayRemoveAllValues(mutableArray);
    assert(CFEqual(read_manifest(driver).get(), initial.get()) && CFEqual(host.storage.get(), initial.get()));
    assert(host.notified(kPlugin, kBoards) == 1 && host.notified(kPlugin, kAudioPlugInPropertyDeviceList) == 1);
    assert(host.notified(kPlugin, kAudioObjectPropertyOwnedObjects) == 1 && host.writes == 1);
    const auto deviceList = addr(kAudioPlugInPropertyDeviceList);
    UInt32 returned = 0;
    AudioObjectID first = 0;
    assert(driver.api()->GetPropertyData(driver.ref, kPlugin, 123, &deviceList, 0, nullptr,
                                       0, &returned, &first) == noErr && returned == 0);

    const auto a = verify_device(driver, CFSTR("io.soundrouter.device.7"), CFSTR("Broadcast"), 2, false);
    const auto aEngine = verify_device(driver, CFSTR("io.soundrouter.engine.7"), CFSTR("cuttlefish Engine"), 2, true);
    const auto b = verify_device(driver, CFSTR("io.soundrouter.device.18446744073709551615"), CFSTR("V\u00e9rification"), 32, false);
    const auto bEngine = verify_device(driver, CFSTR("io.soundrouter.engine.18446744073709551615"), CFSTR("cuttlefish Engine"), 32, true);
    assert((list(driver, kPlugin, kAudioPlugInPropertyDeviceList) == std::vector{a.id, aEngine.id, b.id, bEngine.id}));
    assert(translate(driver, CFSTR("io.soundrouter.engine.2")) == kAudioObjectUnknown);
    reject_invalid(driver, host, initial.get());
    std::puts("PASS: CFPlugIn, custom property crossing, immutable manifests, duplex metadata and validation");

    start(driver, a, 11);
    start(driver, a, 12);
    start(driver, aEngine, 21);
    start(driver, b, 31);
    start(driver, bEngine, 41);
    stop(driver, a, 12);
    assert(get<UInt32>(driver, a.id, kAudioDevicePropertyDeviceIsRunning) == 1);
    assert(host.notified(a.id, kAudioDevicePropertyDeviceIsRunning) == 1);
    verify_clock(driver, a, aEngine);
    Boolean supported, inPlace;
    for (const auto op : {kAudioServerPlugInIOOperationReadInput, kAudioServerPlugInIOOperationWriteMix,
                          kAudioServerPlugInIOOperationProcessOutput}) {
        assert(driver.api()->WillDoIOOperation(driver.ref, a.id, 11, op, &supported, &inPlace) == noErr);
        assert(supported == (op != kAudioServerPlugInIOOperationProcessOutput) && inPlace);
    }

    constexpr double frame = 8190; // Exercise a page boundary and the end of the ring.
    constexpr UInt32 frames = 133;
    auto pass = signal(frames, a.channels, 1);
    auto mix = signal(frames, a.channels, -1);
    auto bSignal = signal(frames, b.channels, -0.5f);
    silence(capture(driver, a, frame, frames));
    silence(capture(driver, aEngine, frame, frames));
    assert(transfer(driver, a, false, frame, frames, pass.data()) == noErr);
    assert(capture(driver, aEngine, frame, frames) == pass);
    silence(capture(driver, a, frame, frames));
    silence(capture(driver, bEngine, frame, frames));
    assert(transfer(driver, aEngine, false, frame, frames, mix.data()) == noErr);
    assert(transfer(driver, b, false, frame, frames, bSignal.data()) == noErr);
    assert(capture(driver, a, frame, frames) == mix);
    assert(capture(driver, aEngine, frame, frames) == pass);
    assert(capture(driver, bEngine, frame, frames) == bSignal);
    silence(capture(driver, b, frame, frames));
    const auto partial = capture(driver, aEngine, frame - 9, frames + 21);
    assert(std::equal(pass.begin(), pass.end(), partial.begin() + 9 * a.channels));
    assert(std::all_of(partial.begin(), partial.begin() + 9 * a.channels, [](float v) { return v == 0; }));
    assert(std::all_of(partial.end() - 12 * a.channels, partial.end(), [](float v) { return v == 0; }));
    assert(transfer(driver, a, true, frame, 0, nullptr) == noErr);
    assert(transfer(driver, a, true, frame, frames, nullptr) == kAudioHardwareIllegalOperationError);
    assert(transfer(driver, a, true, frame, frames, pass.data(), aEngine.input) == kAudioHardwareBadObjectError);
    silence(capture(driver, a, std::numeric_limits<double>::quiet_NaN(), frames));

    const auto current = host.notifications.size();
    assert(publish(driver, initial.get()) == noErr && host.writes == 1 && host.notifications.size() == current);
    assert(translate(driver, CFSTR("io.soundrouter.device.7")) == a.id);
    assert(capture(driver, aEngine, frame, frames) == pass && capture(driver, a, frame, frames) == mix);
    stop(driver, aEngine, 21);
    start(driver, aEngine, 22);
    silence(capture(driver, a, frame, frames));
    assert(capture(driver, aEngine, frame, frames) == pass);
    auto afterWrap = signal(frames, a.channels, 0.75f);
    assert(transfer(driver, a, false, frame + 8192, frames, afterWrap.data()) == noErr);
    assert(capture(driver, aEngine, frame + 8192, frames) == afterWrap);
    silence(capture(driver, aEngine, frame, frames));
    std::puts("PASS: clock, in-place stereo/32-channel samples, isolation, partial underrun, wrap and restart");

    const auto renamed = manifest({{CFSTR("7"), CFSTR("Studio"), 2},
                                   {CFSTR("18446744073709551615"), CFSTR("V\u00e9rification"), 32}});
    assert(publish(driver, renamed.get()) == noErr);
    assert(translate(driver, CFSTR("io.soundrouter.device.7")) == a.id);
    assert(translate(driver, CFSTR("io.soundrouter.engine.7")) == aEngine.id);
    assert(CFEqual(CFValue(get<CFStringRef>(driver, a.id, kAudioObjectPropertyName)).get(), CFSTR("Studio")));
    assert(host.notified(a.id, kAudioObjectPropertyName) == 1 && host.notified(kPlugin, kAudioPlugInPropertyDeviceList) == 1);
    assert(capture(driver, aEngine, frame + 8192, frames) == afterWrap);

    const auto resized = manifest({{CFSTR("7"), CFSTR("Studio"), 1},
                                   {CFSTR("18446744073709551615"), CFSTR("V\u00e9rification"), 32}});
    std::atomic<bool> inFlight{false};
    std::thread oldEndpoint([&] {
        auto data = pass;
        inFlight.store(true, std::memory_order_release);
        while (true) {
            const auto status = transfer(driver, a, false, frame, frames, data.data());
            if (status == kAudioHardwareBadObjectError) {
                break;
            }
            assert(status == noErr);
        }
    });
    while (!inFlight.load(std::memory_order_acquire)) {
        std::this_thread::yield();
    }
    assert(publish(driver, resized.get()) == noErr);
    oldEndpoint.join();
    const auto mono = verify_device(driver, CFSTR("io.soundrouter.device.7"), CFSTR("Studio"), 1, false);
    const auto monoEngine = verify_device(driver, CFSTR("io.soundrouter.engine.7"), CFSTR("cuttlefish Engine"), 1, true);
    assert(mono.id != a.id && mono.input != a.input && mono.output != a.output);
    assert(monoEngine.id != aEngine.id && monoEngine.input != aEngine.input && monoEngine.output != aEngine.output);
    assert(translate(driver, CFSTR("io.soundrouter.engine.18446744073709551615")) == bEngine.id);
    assert(capture(driver, bEngine, frame, frames) == bSignal);
    assert(transfer(driver, a, false, frame, frames, pass.data()) == kAudioHardwareBadObjectError);
    assert(transfer(driver, aEngine, true, frame, frames, pass.data()) == kAudioHardwareBadObjectError);
    start(driver, mono, 51);
    start(driver, monoEngine, 52);
    silence(capture(driver, monoEngine, frame, frames));
    auto monoSignal = signal(frames, mono.channels, 0.5f);
    assert(transfer(driver, mono, false, frame, frames, monoSignal.data()) == noErr);
    assert(capture(driver, monoEngine, frame, frames) == monoSignal);
    stop(driver, mono, 51);
    stop(driver, monoEngine, 52);
    assert(get<UInt32>(driver, mono.id, kAudioDevicePropertyDeviceIsRunning) == 0);
    assert(host.notified(mono.id, kAudioDevicePropertyDeviceIsRunning) == 2);
    change_formats(driver, host, mono, monoEngine, b, bEngine, frame, bSignal);

    auto fullArray = CFArrayCreateMutable(nullptr, 0, &kCFTypeArrayCallBacks);
    const CFValue full(fullArray);
    for (int i = 1; i <= 16; ++i) {
        const CFValue id(CFStringCreateWithFormat(nullptr, nullptr, CFSTR("%d"), 100 + i));
        const auto item = dictionary(id.get(), CFSTR("Board"), number(32).get());
        CFArrayAppendValue(fullArray, item.get());
    }
    assert(publish(driver, full.get()) == noErr && list(driver, kPlugin, kAudioPlugInPropertyDeviceList).size() == 32);
    const auto extra = dictionary(CFSTR("117"), CFSTR("Board"), number(32).get());
    CFArrayAppendValue(fullArray, extra.get());
    assert(publish(driver, full.get()) == kAudioHardwareIllegalOperationError);
    assert(list(driver, kPlugin, kAudioPlugInPropertyDeviceList).size() == 32);

    host.failWrites = true;
    assert(publish(driver, initial.get()) == noErr && CFEqual(read_manifest(driver).get(), initial.get()));
    const auto republished = translate(driver, CFSTR("io.soundrouter.device.7"));
    assert(republished != mono.id && republished != a.id);
    host.failWrites = false;
    assert(publish(driver, empty.get()) == noErr && CFEqual(host.storage.get(), empty.get()));
    assert(list(driver, kPlugin, kAudioPlugInPropertyDeviceList).empty());
    assert(translate(driver, CFSTR("io.soundrouter.device.7")) == kAudioObjectUnknown);
    assert(translate(driver, CFSTR("io.soundrouter.engine.7")) == kAudioObjectUnknown);
    assert(host.configurationRequests == 0);
    std::puts("PASS: idempotence, rename/resize while running, stale generation isolation, 16-board limit and clear");
}

void restore(const Driver& driver, Host& host) {
    const auto saved = manifest({{CFSTR("9"), CFSTR("Stored"), 4}, {CFSTR("10"), CFSTR("New"), 1, 96000, 1024}});
    host.storage.reset(CFRetain(saved.get()));
    assert(driver.api()->Initialize(driver.ref, &host.api) == noErr);
    assert(host.reads == 1 && host.writes == 0 && host.notifications.empty());
    assert(CFEqual(read_manifest(driver).get(), saved.get()));
    verify_device(driver, CFSTR("io.soundrouter.device.9"), CFSTR("Stored"), 4, false);
    verify_device(driver, CFSTR("io.soundrouter.engine.9"), CFSTR("cuttlefish Engine"), 4, true);
    verify_device(driver, CFSTR("io.soundrouter.device.10"), CFSTR("New"), 1, false, 96000, 1024);
    verify_device(driver, CFSTR("io.soundrouter.engine.10"), CFSTR("cuttlefish Engine"), 1, true, 96000, 1024);
    assert(publish(driver, saved.get()) == noErr && host.writes == 0 && host.notifications.empty());
    assert(publish(driver, manifest({}).get()) == noErr && host.writes == 1);
    assert(list(driver, kPlugin, kAudioPlugInPropertyDeviceList).empty());
    std::puts("PASS: fresh host restores saved manifest; the next application manifest is authoritative");
}

} // namespace

int main(int argc, char** argv) {
    assert(argc == 2 || argc == 3);
    const Driver driver(argv[1]);
    Host host(driver);
    if (argc == 3) {
        restore(driver, host);
    } else {
        run(driver, host);
    }
}
