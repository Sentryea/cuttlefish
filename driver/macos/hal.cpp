#include "bridge.hpp"

#include <CoreAudio/AudioHardware.h>
#include <CoreAudio/AudioServerPlugIn.h>
#include <CoreFoundation/CFPlugInCOM.h>
#include <mach/mach_time.h>

#include <cmath>
#include <mutex>
#include <new>
#include <thread>
#include <utility>

namespace {
using namespace cuttlefish;

constexpr size_t kMaxBoards = 16;
constexpr UInt32 kMaxChannels = 32;
constexpr auto kBoards = static_cast<AudioObjectPropertySelector>('srbd');
constexpr auto kBoardFormats = static_cast<AudioObjectPropertySelector>('srfm');
constexpr UInt32 kDefaultRate = 48000;
constexpr UInt32 kDefaultBufferFrames = 512;
constexpr UInt32 kZeroTimeStampPeriod = 16384;
constexpr auto kClockDomain = static_cast<UInt32>('srrt');
constexpr AudioObjectID kFirstDevice = 2;
constexpr AudioObjectID kObjectsPerBoard = 6;
constexpr UInt32 kReplacing = UInt32{1} << 31;

static_assert(std::atomic<UInt32>::is_always_lock_free);
static_assert(std::atomic<uint64_t>::is_always_lock_free);

struct ReleaseCF {
    void operator()(CFTypeRef value) const { CFRelease(value); }
};
using CFValue = std::unique_ptr<const void, ReleaseCF>;

struct BoardSpec {
    uint64_t key;
    CFStringRef id;
    CFStringRef name;
    UInt32 channels;
    UInt32 sampleRate;
    UInt32 bufferFrames;
};

struct Board {
    Board(AudioObjectID first, const BoardSpec& spec, double ticksPerSecond)
        : first(first), key(spec.key), channels(spec.channels),
          sampleRate(spec.sampleRate), bufferFrames(spec.bufferFrames),
          transferLatency(2 * bufferFrames), ticksPerFrame(ticksPerSecond / sampleRate),
          name(CFRetain(spec.name)),
          publicUID(CFStringCreateWithFormat(nullptr, nullptr, CFSTR("io.soundrouter.device.%@"), spec.id)),
          engineUID(CFStringCreateWithFormat(nullptr, nullptr, CFSTR("io.soundrouter.engine.%@"), spec.id)),
          passThru(spec.channels), mix(spec.channels) {}

    AudioObjectID device(bool engine) const { return first + (engine ? 3 : 0); }
    AudioObjectID stream(bool engine, bool input) const { return device(engine) + (input ? 1 : 2); }
    Bridge& outgoing(bool engine) { return engine ? mix : passThru; }
    Bridge& incoming(bool engine) { return engine ? passThru : mix; }

    const AudioObjectID first;
    const uint64_t key;
    const UInt32 channels;
    const Float64 sampleRate;
    const UInt32 bufferFrames;
    // Allow two target I/O cycles between the writer and independently scheduled reader.
    const UInt32 transferLatency;
    const double ticksPerFrame;
    CFValue name;
    const CFValue publicUID;
    const CFValue engineUID;
    UInt32 running[2] = {};
    std::atomic<bool> streamActive[2][2]{{true, true}, {true, true}};
    Bridge passThru;
    Bridge mix;
};

// AudioObjectIDs encode the slot as well as a never-reused generation. The
// property mutex covers the published manifest. Real-time calls pin just their
// slot and never wait for the publisher or free a retired board themselves.
struct Slot {
    std::unique_ptr<Board> board;
    std::atomic<UInt32> pins{0};

    void replace(std::unique_ptr<Board>& replacement) {
        pins.fetch_or(kReplacing, std::memory_order_acq_rel);
        while (pins.load(std::memory_order_acquire) != kReplacing) {
            std::this_thread::yield();
        }
        board.swap(replacement);
        pins.fetch_and(~kReplacing, std::memory_order_release);
    }
};

std::array<Slot, kMaxBoards> gSlots;
std::array<size_t, kMaxBoards> gOrder;
size_t gCount = 0;
uint64_t gGeneration = 0;
CFValue gManifest;
AudioServerPlugInHostRef gHost = nullptr;
std::mutex gStateMutex;
std::mutex gPublishMutex;

UInt64 gClockAnchor = 0;
double gHostTicksPerSecond = 0;

extern AudioServerPlugInDriverInterface gCallbacks;
AudioServerPlugInDriverInterface* gInterface = &gCallbacks;
const AudioServerPlugInDriverRef gDriver = &gInterface;
std::atomic<ULONG> gReferences{0};

AudioObjectPropertyAddress address(AudioObjectPropertySelector selector) {
    return {selector, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain};
}

Slot& slot_for(AudioObjectID object) {
    return gSlots[((object - kFirstDevice) / kObjectsPerBoard) % kMaxBoards];
}

struct Object {
    Board* board = nullptr;
    UInt32 index = 0;

    bool engine() const { return index >= 3; }
    bool is_device() const { return index % 3 == 0; }
    bool input() const { return index % 3 == 1; }
};

Object identify(Board* board, AudioObjectID id) {
    if (!board || id < board->first || id - board->first >= kObjectsPerBoard) {
        return {};
    }
    return {board, id - board->first};
}

Object find_locked(AudioObjectID id) {
    return id >= kFirstDevice ? identify(slot_for(id).board.get(), id) : Object{};
}

struct PinnedDevice {
    explicit PinnedDevice(AudioObjectID id) {
        if (id < kFirstDevice) {
            return;
        }
        slot = &slot_for(id);
        if (!(slot->pins.fetch_add(1, std::memory_order_acquire) & kReplacing)) {
            const auto found = identify(slot->board.get(), id);
            if (found.board && found.is_device()) {
                object = found;
            }
        }
    }

    ~PinnedDevice() {
        if (slot) {
            slot->pins.fetch_sub(1, std::memory_order_release);
        }
    }

    PinnedDevice(const PinnedDevice&) = delete;
    PinnedDevice& operator=(const PinnedDevice&) = delete;

    Slot* slot = nullptr;
    Object object;
};

bool parse_id(CFStringRef text, uint64_t& value) {
    const auto length = CFStringGetLength(text);
    if (length < 1 || length > 20 || CFStringGetCharacterAtIndex(text, 0) == '0') {
        return false;
    }
    value = 0;
    for (CFIndex i = 0; i < length; ++i) {
        const auto character = CFStringGetCharacterAtIndex(text, i);
        if (character < '0' || character > '9') {
            return false;
        }
        const uint64_t digit = character - '0';
        if (value > (UINT64_MAX - digit) / 10) {
            return false;
        }
        value = value * 10 + digit;
    }
    return true;
}

bool read_integer(CFTypeRef value, SInt32& result) {
    return value && CFGetTypeID(value) == CFNumberGetTypeID() &&
        CFNumberGetValue(static_cast<CFNumberRef>(value), kCFNumberSInt32Type, &result);
}

OSStatus read_manifest(CFTypeRef value, std::array<BoardSpec, kMaxBoards>& specs, size_t& count) {
    if (!value || CFGetTypeID(value) != CFArrayGetTypeID()) {
        return kAudioHardwareIllegalOperationError;
    }
    const auto array = static_cast<CFArrayRef>(value);
    count = static_cast<size_t>(CFArrayGetCount(array));
    if (count > kMaxBoards) {
        return kAudioHardwareIllegalOperationError;
    }
    for (size_t i = 0; i < count; ++i) {
        const auto item = CFArrayGetValueAtIndex(array, static_cast<CFIndex>(i));
        if (!item || CFGetTypeID(item) != CFDictionaryGetTypeID()) {
            return kAudioHardwareIllegalOperationError;
        }
        const auto dictionary = static_cast<CFDictionaryRef>(item);
        const auto fields = CFDictionaryGetCount(dictionary);
        const auto id = static_cast<CFStringRef>(CFDictionaryGetValue(dictionary, CFSTR("id")));
        const auto name = static_cast<CFStringRef>(CFDictionaryGetValue(dictionary, CFSTR("name")));
        uint64_t key;
        SInt32 channels;
        if ((fields != 3 && fields != 5) ||
            !id || CFGetTypeID(id) != CFStringGetTypeID() || !parse_id(id, key) ||
            !name || CFGetTypeID(name) != CFStringGetTypeID() ||
            !read_integer(CFDictionaryGetValue(dictionary, CFSTR("channels")), channels) ||
            channels < 1 || channels > static_cast<SInt32>(kMaxChannels)) {
            return kAudioHardwareIllegalOperationError;
        }
        SInt32 sampleRate = kDefaultRate;
        SInt32 bufferFrames = kDefaultBufferFrames;
        if (fields == 5 &&
            (!read_integer(CFDictionaryGetValue(dictionary, CFSTR("sample_rate")), sampleRate) ||
             !read_integer(CFDictionaryGetValue(dictionary, CFSTR("buffer_frames")), bufferFrames))) {
            return kAudioHardwareIllegalOperationError;
        }
        if ((sampleRate != 44100 && sampleRate != 48000 && sampleRate != 96000) ||
            (bufferFrames != 128 && bufferFrames != 256 && bufferFrames != 512 && bufferFrames != 1024)) {
            return kAudioDeviceUnsupportedFormatError;
        }
        for (size_t j = 0; j < i; ++j) {
            if (specs[j].key == key) {
                return kAudioHardwareIllegalOperationError;
            }
        }
        specs[i] = {key, id, name, static_cast<UInt32>(channels),
                    static_cast<UInt32>(sampleRate), static_cast<UInt32>(bufferFrames)};
    }
    return noErr;
}

struct Changes {
    bool manifest = false;
    bool devices = false;
    std::array<AudioObjectID, kMaxBoards> renamed{};
    size_t names = 0;
};

// Caller serializes writes with the storage operation. Neither storage nor
// notification calls are made with the live property mutex held.
OSStatus replace_manifest(CFPropertyListRef proposed, Changes& changes, CFValue& published) {
    std::array<BoardSpec, kMaxBoards> specs;
    size_t count;
    if (const auto status = read_manifest(proposed, specs, count); status != noErr) {
        return status;
    }

    const std::lock_guard state(gStateMutex);
    if (CFEqual(gManifest.get(), proposed)) {
        return noErr;
    }
    CFValue next(CFPropertyListCreateDeepCopy(nullptr, proposed, kCFPropertyListImmutable));
    if (!next || read_manifest(next.get(), specs, count) != noErr) {
        return kAudioHardwareUnspecifiedError;
    }

    std::array<size_t, kMaxBoards> order{};
    order.fill(kMaxBoards);
    std::array<bool, kMaxBoards> used{};
    for (size_t i = 0; i < count; ++i) {
        for (size_t slot = 0; slot < kMaxBoards; ++slot) {
            if (const auto& board = gSlots[slot].board; board && board->key == specs[i].key) {
                order[i] = slot;
                used[slot] = true;
                break;
            }
        }
    }
    for (size_t i = 0; i < count; ++i) {
        if (order[i] == kMaxBoards) {
            const auto free = std::find(used.begin(), used.end(), false);
            order[i] = static_cast<size_t>(free - used.begin());
            *free = true;
        }
    }

    // Prepare all replacements before touching anything the host can query.
    std::array<std::unique_ptr<Board>, kMaxBoards> replacements;
    auto nextGeneration = gGeneration;
    bool devicesChanged = gCount != count;
    for (size_t i = 0; i < count; ++i) {
        const auto slot = order[i];
        const auto& current = gSlots[slot].board;
        const auto& spec = specs[i];
        if (gOrder[i] != slot) {
            devicesChanged = true;
        }
        if (current && current->key == spec.key && current->channels == spec.channels &&
            current->sampleRate == spec.sampleRate && current->bufferFrames == spec.bufferFrames) {
            continue;
        }
        // Publish a new pair together. The old objects keep their immutable I/O
        // format until retirement, and HAL clients reconnect using the same UIDs.
        const auto first = kFirstDevice + (nextGeneration * kMaxBoards + slot) * kObjectsPerBoard;
        if (first + kObjectsPerBoard - 1 > UINT32_MAX) {
            return kAudioHardwareUnspecifiedError;
        }
        ++nextGeneration;
        replacements[slot] = std::make_unique<Board>(static_cast<AudioObjectID>(first), spec,
                                                      gHostTicksPerSecond);
        if (!replacements[slot]->publicUID || !replacements[slot]->engineUID) {
            return kAudioHardwareUnspecifiedError;
        }
        devicesChanged = true;
    }

    for (size_t slot = 0; slot < kMaxBoards; ++slot) {
        if (replacements[slot] || (!used[slot] && gSlots[slot].board)) {
            gSlots[slot].replace(replacements[slot]);
        }
    }
    for (size_t i = 0; i < count; ++i) {
        auto& board = *gSlots[order[i]].board;
        if (!CFEqual(board.name.get(), specs[i].name)) {
            board.name.reset(CFRetain(specs[i].name));
            changes.renamed[changes.names++] = board.device(false);
        }
    }
    gGeneration = nextGeneration;
    gCount = count;
    gOrder = order;
    gManifest = std::move(next);
    published.reset(CFRetain(gManifest.get()));
    changes.manifest = true;
    changes.devices = devicesChanged;
    return noErr;
}

void notify_property(AudioObjectID object, AudioObjectPropertySelector selector) {
    const auto key = address(selector);
    gHost->PropertiesChanged(gHost, object, 1, &key);
}

void notify(const Changes& changes) {
    if (!changes.manifest) {
        return;
    }
    const AudioObjectPropertyAddress plugin[] = {
        address(kBoards), address(kAudioPlugInPropertyDeviceList), address(kAudioObjectPropertyOwnedObjects),
    };
    gHost->PropertiesChanged(gHost, kAudioObjectPlugInObject, changes.devices ? 3u : 1u, plugin);
    for (size_t i = 0; i < changes.names; ++i) {
        notify_property(changes.renamed[i], kAudioObjectPropertyName);
    }
}

CFUUIDRef factory_id() {
    return CFUUIDGetConstantUUIDWithBytes(nullptr, 0x6B, 0x8C, 0x3B, 0x96, 0x59, 0xFF, 0x48, 0x90,
                                          0x86, 0x71, 0xFF, 0x5D, 0x82, 0x5A, 0x19, 0xEF);
}

ULONG add_ref(void* driver) {
    if (driver != gDriver) {
        return 0;
    }
    const auto previous = gReferences.fetch_add(1, std::memory_order_relaxed);
    if (!previous) {
        CFPlugInAddInstanceForFactory(factory_id());
    }
    return previous + 1;
}

ULONG release(void* driver) {
    if (driver != gDriver) {
        return 0;
    }
    const auto previous = gReferences.fetch_sub(1, std::memory_order_relaxed);
    if (previous == 1) {
        CFPlugInRemoveInstanceForFactory(factory_id());
    }
    return previous - 1;
}

HRESULT query_interface(void* driver, REFIID iid, LPVOID* result) {
    if (!result || driver != gDriver) {
        return E_POINTER;
    }
    *result = nullptr;
    const CFValue uuid(CFUUIDCreateFromUUIDBytes(nullptr, iid));
    if (!uuid || (!CFEqual(uuid.get(), IUnknownUUID) &&
                  !CFEqual(uuid.get(), kAudioServerPlugInDriverInterfaceUUID))) {
        return E_NOINTERFACE;
    }
    add_ref(driver);
    *result = gDriver;
    return S_OK;
}

OSStatus initialize(AudioServerPlugInDriverRef driver, AudioServerPlugInHostRef host) {
    if (driver != gDriver) {
        return kAudioHardwareBadObjectError;
    }
    const std::lock_guard publish(gPublishMutex);
    {
        const std::lock_guard state(gStateMutex);
        if (gHost) {
            return gHost == host ? noErr : kAudioHardwareIllegalOperationError;
        }
        mach_timebase_info_data_t timebase;
        mach_timebase_info(&timebase);
        gClockAnchor = mach_absolute_time();
        gHostTicksPerSecond = 1.0e9 * timebase.denom / timebase.numer;
        gManifest.reset(CFArrayCreate(nullptr, nullptr, 0, &kCFTypeArrayCallBacks));
        if (!gManifest) {
            return kAudioHardwareUnspecifiedError;
        }
        gHost = host;
    }
    if (host->CopyFromStorage) {
        CFPropertyListRef stored = nullptr;
        const auto status = host->CopyFromStorage(host, CFSTR("boards-v1"), &stored);
        const CFValue storage(stored);
        if (status == noErr && storage) {
            Changes changes;
            CFValue published;
            try {
                replace_manifest(storage.get(), changes, published);
            } catch (const std::bad_alloc&) {
                // The app can still republish its authoritative manifest.
            }
        }
    }
    return noErr;
}

OSStatus create_device(AudioServerPlugInDriverRef, CFDictionaryRef,
                       const AudioServerPlugInClientInfo*, AudioObjectID*) {
    return kAudioHardwareUnsupportedOperationError;
}

OSStatus destroy_device(AudioServerPlugInDriverRef, AudioObjectID) {
    return kAudioHardwareUnsupportedOperationError;
}

OSStatus device_client(AudioServerPlugInDriverRef driver, AudioObjectID id,
                       const AudioServerPlugInClientInfo*) {
    const std::lock_guard state(gStateMutex);
    const auto found = find_locked(id);
    return driver == gDriver && found.board && found.is_device() ? noErr : kAudioHardwareBadObjectError;
}

OSStatus configuration_change(AudioServerPlugInDriverRef, AudioObjectID, UInt64, void*) {
    return kAudioHardwareUnsupportedOperationError;
}

struct Property {
    const AudioObjectPropertyAddress& key;
    UInt32 qualifierSize = 0;
    const void* qualifier = nullptr;
    UInt32 capacity = 0;
    void* data = nullptr;
    bool reading = false;
    UInt32 size = 0;
    bool settable = false;

    template<typename T>
    OSStatus value(const T& result) {
        size = sizeof(T);
        if (reading) {
            if (!data || capacity < size) {
                return kAudioHardwareBadPropertySizeError;
            }
            std::memcpy(data, &result, size);
        }
        return noErr;
    }

    OSStatus cf(CFTypeRef result) {
        if (reading && data && capacity >= sizeof(result)) {
            if (!result) {
                return kAudioHardwareUnspecifiedError;
            }
            CFRetain(result);
        }
        return value(result);
    }

    template<typename T>
    OSStatus list(const T* items, size_t count) {
        // The list may have changed since GetPropertyDataSize. The host can
        // still retrieve the prefix that fits its caller's supplied buffer.
        if (reading) {
            count = std::min(count, static_cast<size_t>(capacity / sizeof(T)));
            if (count) {
                if (!data) {
                    return kAudioHardwareBadPropertySizeError;
                }
                std::memcpy(data, items, count * sizeof(T));
            }
        }
        size = static_cast<UInt32>(count * sizeof(T));
        return noErr;
    }

    OSStatus owned(const AudioObjectID* objects, size_t count, AudioClassID type) {
        if (key.mSelector == kAudioObjectPropertyOwnedObjects && qualifierSize) {
            if (!qualifier || qualifierSize % sizeof(AudioClassID) != 0) {
                return kAudioHardwareBadPropertySizeError;
            }
            bool matches = false;
            for (size_t i = 0; i < qualifierSize; i += sizeof(AudioClassID)) {
                AudioClassID filter;
                std::memcpy(&filter, static_cast<const char*>(qualifier) + i, sizeof(filter));
                if (filter == type || filter == kAudioObjectClassID || filter == kAudioObjectClassIDWildcard) {
                    matches = true;
                    break;
                }
            }
            if (!matches) {
                count = 0;
            }
        }
        return list(objects, count);
    }
};

OSStatus plugin_property(Property& prop) {
    if (prop.key.mScope != kAudioObjectPropertyScopeGlobal) {
        return kAudioHardwareUnknownPropertyError;
    }
    switch (prop.key.mSelector) {
        case kAudioObjectPropertyBaseClass: return prop.value(kAudioObjectClassID);
        case kAudioObjectPropertyClass: return prop.value(kAudioPlugInClassID);
        case kAudioObjectPropertyOwner: return prop.value(kAudioObjectSystemObject);
        case kAudioObjectPropertyName: return prop.cf(CFSTR("cuttlefish Virtual Audio"));
        case kAudioObjectPropertyManufacturer: return prop.cf(CFSTR("cuttlefish"));
        case kAudioPlugInPropertyBundleID: return prop.cf(CFSTR("io.soundrouter.driver"));
        case kAudioPlugInPropertyResourceBundle: return prop.cf(CFSTR(""));
        case kAudioPlugInPropertyBoxList:
        case kAudioPlugInPropertyClockDeviceList: return prop.list<AudioObjectID>(nullptr, 0);
        case kAudioObjectPropertyOwnedObjects:
        case kAudioPlugInPropertyDeviceList: {
            // Both devices must be published here so the HAL can register the
            // companion. Its IsHidden property filters the system device list.
            std::array<AudioObjectID, 2 * kMaxBoards> objects;
            for (size_t i = 0; i < gCount; ++i) {
                const auto& board = *gSlots[gOrder[i]].board;
                objects[2 * i] = board.device(false);
                objects[2 * i + 1] = board.device(true);
            }
            return prop.owned(objects.data(), 2 * gCount, kAudioDeviceClassID);
        }
        case kAudioPlugInPropertyTranslateUIDToDevice: {
            AudioObjectID result = kAudioObjectUnknown;
            if (prop.reading || prop.qualifierSize) {
                CFStringRef uid;
                if (prop.qualifierSize != sizeof(uid) || !prop.qualifier) {
                    return kAudioHardwareBadPropertySizeError;
                }
                std::memcpy(&uid, prop.qualifier, sizeof(uid));
                if (!uid || CFGetTypeID(uid) != CFStringGetTypeID()) {
                    return kAudioHardwareIllegalOperationError;
                }
                for (size_t i = 0; i < gCount; ++i) {
                    const auto& board = *gSlots[gOrder[i]].board;
                    if (CFEqual(uid, board.publicUID.get())) {
                        result = board.device(false);
                        break;
                    }
                    if (CFEqual(uid, board.engineUID.get())) {
                        result = board.device(true);
                        break;
                    }
                }
            }
            return prop.value(result);
        }
        case kAudioObjectPropertyCustomPropertyInfoList: {
            const AudioServerPlugInCustomPropertyInfo info[] = {
                {kBoards, kAudioServerPlugInCustomPropertyDataTypeCFPropertyList,
                 kAudioServerPlugInCustomPropertyDataTypeNone},
                {kBoardFormats, kAudioServerPlugInCustomPropertyDataTypeCFPropertyList,
                 kAudioServerPlugInCustomPropertyDataTypeNone},
            };
            return prop.list(info, std::size(info));
        }
        case kBoardFormats:
            if (prop.qualifierSize != 0) {
                return kAudioHardwareBadPropertySizeError;
            }
            return prop.cf(kCFBooleanTrue);
        case kBoards:
            if (prop.qualifierSize != 0) {
                return kAudioHardwareBadPropertySizeError;
            }
            prop.settable = true;
            return prop.cf(gManifest.get());
        default: return kAudioHardwareUnknownPropertyError;
    }
}

OSStatus device_property(Property& prop, const Object& object) {
    const auto& board = *object.board;
    const auto scope = prop.key.mScope;
    const bool engine = object.engine();
    const bool global = scope == kAudioObjectPropertyScopeGlobal;
    const bool input = scope == kAudioObjectPropertyScopeInput;
    if (!global && !input && scope != kAudioObjectPropertyScopeOutput) {
        return kAudioHardwareUnknownPropertyError;
    }
    switch (prop.key.mSelector) {
        case kAudioObjectPropertyOwnedObjects:
        case kAudioDevicePropertyStreams: {
            const AudioObjectID streams[] = {board.stream(engine, true), board.stream(engine, false)};
            return prop.owned(streams + (!global && !input), global ? 2 : 1, kAudioStreamClassID);
        }
        case kAudioDevicePropertyStreamConfiguration: {
            if (global) {
                return kAudioHardwareUnknownPropertyError;
            }
            const AudioBufferList layout{1, {{board.channels, board.channels * UInt32(sizeof(float)), nullptr}}};
            return prop.value(layout);
        }
        case kAudioDevicePropertyDeviceCanBeDefaultDevice:
            return prop.value<UInt32>(!engine);
        case kAudioDevicePropertyDeviceCanBeDefaultSystemDevice:
            return prop.value<UInt32>(!engine && !input);
        // Control Center also queries the transport on the directional scope.
        case kAudioDevicePropertyTransportType:
            return prop.value(kAudioDeviceTransportTypeVirtual);
        case kAudioDevicePropertyLatency: return prop.value<UInt32>(input ? board.transferLatency : 0);
        case kAudioDevicePropertySafetyOffset: return prop.value<UInt32>(0);
        case kAudioDevicePropertyPreferredChannelsForStereo: {
            if (global || board.channels == 1) {
                return kAudioHardwareUnknownPropertyError;
            }
            const UInt32 stereo[2] = {1, 2};
            return prop.value(stereo);
        }
        case kAudioDevicePropertyPreferredChannelLayout: {
            if (global) {
                return kAudioHardwareUnknownPropertyError;
            }
            const AudioChannelLayoutTag tag = board.channels == 1 ? kAudioChannelLayoutTag_Mono :
                board.channels == 2 ? kAudioChannelLayoutTag_Stereo :
                kAudioChannelLayoutTag_DiscreteInOrder | board.channels;
            const UInt32 layout[] = {tag, 0, 0};
            static_assert(sizeof(layout) == offsetof(AudioChannelLayout, mChannelDescriptions));
            return prop.value(layout);
        }
        default: break;
    }
    if (!global) {
        return kAudioHardwareUnknownPropertyError;
    }
    switch (prop.key.mSelector) {
        case kAudioObjectPropertyBaseClass: return prop.value(kAudioObjectClassID);
        case kAudioObjectPropertyClass: return prop.value(kAudioDeviceClassID);
        case kAudioObjectPropertyOwner: return prop.value(kAudioObjectPlugInObject);
        case kAudioObjectPropertyName:
            return prop.cf(engine ? CFSTR("cuttlefish Engine") : board.name.get());
        case kAudioObjectPropertyModelName:
        case kAudioObjectPropertyManufacturer: return prop.cf(CFSTR("cuttlefish"));
        case kAudioDevicePropertyDeviceUID: return prop.cf(engine ? board.engineUID.get() : board.publicUID.get());
        case kAudioDevicePropertyModelUID: return prop.cf(CFSTR("io.soundrouter.duplex"));
        case kAudioDevicePropertyRelatedDevices: return prop.value(board.device(engine));
        case kAudioDevicePropertyClockDomain:
            return prop.value(kClockDomain + (board.first - kFirstDevice) / kObjectsPerBoard);
        case kAudioDevicePropertyDeviceIsAlive: return prop.value<UInt32>(1);
        case kAudioDevicePropertyDeviceIsRunning: return prop.value<UInt32>(board.running[engine] != 0);
        case kAudioDevicePropertyIsHidden: return prop.value<UInt32>(engine);
        case kAudioDevicePropertyNominalSampleRate: return prop.value(board.sampleRate);
        case kAudioDevicePropertyAvailableNominalSampleRates:
            return prop.value(AudioValueRange{board.sampleRate, board.sampleRate});
        case kAudioObjectPropertyControlList: return prop.list<AudioObjectID>(nullptr, 0);
        case kAudioDevicePropertyZeroTimeStampPeriod: return prop.value(kZeroTimeStampPeriod);
        case kAudioDevicePropertyClockAlgorithm: return prop.value(kAudioDeviceClockAlgorithmRaw);
        case kAudioDevicePropertyClockIsStable: return prop.value<UInt32>(1);
        default: return kAudioHardwareUnknownPropertyError;
    }
}

AudioStreamBasicDescription format(const Board& board) {
    const UInt32 bytes = board.channels * sizeof(float);
    return {board.sampleRate, kAudioFormatLinearPCM, kAudioFormatFlagsNativeFloatPacked,
            bytes, 1, bytes, board.channels, 32, 0};
}

OSStatus stream_property(Property& prop, const Object& object) {
    if (prop.key.mScope != kAudioObjectPropertyScopeGlobal) {
        return kAudioHardwareUnknownPropertyError;
    }
    const auto& board = *object.board;
    switch (prop.key.mSelector) {
        case kAudioObjectPropertyBaseClass: return prop.value(kAudioObjectClassID);
        case kAudioObjectPropertyClass: return prop.value(kAudioStreamClassID);
        case kAudioObjectPropertyOwner: return prop.value(board.device(object.engine()));
        case kAudioObjectPropertyOwnedObjects: return prop.owned(nullptr, 0, kAudioObjectClassID);
        case kAudioStreamPropertyIsActive:
            prop.settable = true;
            return prop.value<UInt32>(board.streamActive[object.engine()][object.input()].load(std::memory_order_relaxed));
        case kAudioStreamPropertyDirection: return prop.value<UInt32>(object.input());
        case kAudioStreamPropertyTerminalType: return prop.value(kAudioStreamTerminalTypeLine);
        case kAudioStreamPropertyStartingChannel: return prop.value<UInt32>(1);
        case kAudioStreamPropertyLatency: return prop.value<UInt32>(0);
        case kAudioStreamPropertyVirtualFormat:
        case kAudioStreamPropertyPhysicalFormat: return prop.value(format(board));
        case kAudioStreamPropertyAvailableVirtualFormats:
        case kAudioStreamPropertyAvailablePhysicalFormats:
            return prop.value(AudioStreamRangedDescription{format(board), {board.sampleRate, board.sampleRate}});
        default: return kAudioHardwareUnknownPropertyError;
    }
}

OSStatus property(AudioObjectID id, Property& prop) {
    if (prop.key.mElement != kAudioObjectPropertyElementMain) {
        return kAudioHardwareUnknownPropertyError;
    }
    if (id == kAudioObjectPlugInObject) {
        return plugin_property(prop);
    }
    const auto object = find_locked(id);
    if (!object.board) {
        return kAudioHardwareBadObjectError;
    }
    return object.is_device() ? device_property(prop, object) : stream_property(prop, object);
}

Boolean has_property(AudioServerPlugInDriverRef driver, AudioObjectID id, pid_t,
                     const AudioObjectPropertyAddress* key) {
    if (driver != gDriver) {
        return false;
    }
    const std::lock_guard state(gStateMutex);
    Property prop{*key};
    return property(id, prop) == noErr;
}

OSStatus is_settable(AudioServerPlugInDriverRef driver, AudioObjectID id, pid_t,
                     const AudioObjectPropertyAddress* key, Boolean* settable) {
    if (driver != gDriver) {
        return kAudioHardwareBadObjectError;
    }
    const std::lock_guard state(gStateMutex);
    Property prop{*key};
    const auto status = property(id, prop);
    *settable = prop.settable;
    return status;
}

OSStatus get_size(AudioServerPlugInDriverRef driver, AudioObjectID id, pid_t,
                  const AudioObjectPropertyAddress* key, UInt32 qualifierSize,
                  const void* qualifier, UInt32* size) {
    if (driver != gDriver) {
        return kAudioHardwareBadObjectError;
    }
    const std::lock_guard state(gStateMutex);
    Property prop{*key, qualifierSize, qualifier};
    const auto status = property(id, prop);
    *size = status == noErr ? prop.size : 0;
    return status;
}

OSStatus get_data(AudioServerPlugInDriverRef driver, AudioObjectID id, pid_t,
                  const AudioObjectPropertyAddress* key, UInt32 qualifierSize,
                  const void* qualifier, UInt32 capacity, UInt32* size, void* data) {
    if (driver != gDriver) {
        return kAudioHardwareBadObjectError;
    }
    const std::lock_guard state(gStateMutex);
    Property prop{*key, qualifierSize, qualifier, capacity, data, true};
    const auto status = property(id, prop);
    *size = status == noErr ? prop.size : 0;
    return status;
}

OSStatus set_data(AudioServerPlugInDriverRef driver, AudioObjectID id, pid_t process,
                  const AudioObjectPropertyAddress* key, UInt32 qualifierSize,
                  const void*, UInt32 size, const void* data) {
    Boolean settable = false;
    const auto status = is_settable(driver, id, process, key, &settable);
    if (status != noErr) {
        return status;
    }
    if (!settable) {
        return kAudioHardwareIllegalOperationError;
    }
    if (qualifierSize || size != (key->mSelector == kBoards ? sizeof(CFPropertyListRef) : sizeof(UInt32))) {
        return kAudioHardwareBadPropertySizeError;
    }
    if (key->mSelector == kBoards) {
        CFPropertyListRef next;
        std::memcpy(&next, data, sizeof(next));
        Changes changes;
        {
            const std::lock_guard publish(gPublishMutex);
            CFValue published;
            try {
                if (const auto applied = replace_manifest(next, changes, published); applied != noErr) {
                    return applied;
                }
            } catch (const std::bad_alloc&) {
                return kAudioHardwareUnspecifiedError;
            }
            if (published && gHost->WriteToStorage) {
                gHost->WriteToStorage(gHost, CFSTR("boards-v1"), published.get());
            }
        }
        notify(changes);
        return noErr;
    }
    UInt32 active;
    std::memcpy(&active, data, sizeof(active));
    bool changed;
    {
        const std::lock_guard state(gStateMutex);
        const auto object = find_locked(id);
        if (!object.board) {
            return kAudioHardwareBadObjectError;
        }
        changed = object.board->streamActive[object.engine()][object.input()]
            .exchange(active != 0, std::memory_order_relaxed) != (active != 0);
    }
    if (changed) {
        gHost->PropertiesChanged(gHost, id, 1, key);
    }
    return noErr;
}

OSStatus start_io(AudioServerPlugInDriverRef driver, AudioObjectID id, UInt32) {
    bool first;
    {
        const std::lock_guard state(gStateMutex);
        const auto object = find_locked(id);
        if (driver != gDriver || !object.board || !object.is_device()) {
            return kAudioHardwareBadObjectError;
        }
        auto& count = object.board->running[object.engine()];
        if (count == UINT32_MAX) {
            return kAudioHardwareIllegalOperationError;
        }
        first = count++ == 0;
        if (first) {
            object.board->outgoing(object.engine()).restart_writer();
        }
    }
    if (first) {
        notify_property(id, kAudioDevicePropertyDeviceIsRunning);
    }
    return noErr;
}

OSStatus stop_io(AudioServerPlugInDriverRef driver, AudioObjectID id, UInt32) {
    bool last;
    {
        const std::lock_guard state(gStateMutex);
        const auto object = find_locked(id);
        if (driver != gDriver || !object.board || !object.is_device()) {
            return kAudioHardwareBadObjectError;
        }
        auto& count = object.board->running[object.engine()];
        if (!count) {
            return kAudioHardwareIllegalOperationError;
        }
        last = --count == 0;
    }
    if (last) {
        notify_property(id, kAudioDevicePropertyDeviceIsRunning);
    }
    return noErr;
}

OSStatus zero_time(AudioServerPlugInDriverRef driver, AudioObjectID id, UInt32,
                   Float64* sample, UInt64* host, UInt64* seed) {
    const PinnedDevice pin(id);
    if (driver != gDriver || !pin.object.board) {
        return kAudioHardwareBadObjectError;
    }
    // Both devices stay on the same mach clock even if one starts later.
    const auto& board = *pin.object.board;
    const auto elapsed = mach_absolute_time() - gClockAnchor;
    const auto period = static_cast<UInt64>(elapsed / (board.ticksPerFrame * kZeroTimeStampPeriod));
    *sample = static_cast<Float64>(period) * kZeroTimeStampPeriod;
    *host = gClockAnchor + static_cast<UInt64>(*sample * board.ticksPerFrame);
    *seed = board.first;
    return noErr;
}

OSStatus will_do_io(AudioServerPlugInDriverRef driver, AudioObjectID id, UInt32, UInt32 op,
                    Boolean* willDo, Boolean* inPlace) {
    const PinnedDevice pin(id);
    if (driver != gDriver || !pin.object.board) {
        return kAudioHardwareBadObjectError;
    }
    *willDo = op == kAudioServerPlugInIOOperationReadInput || op == kAudioServerPlugInIOOperationWriteMix;
    *inPlace = true;
    return noErr;
}

OSStatus io_boundary(AudioServerPlugInDriverRef, AudioObjectID, UInt32, UInt32, UInt32,
                     const AudioServerPlugInIOCycleInfo*) {
    return noErr;
}

OSStatus do_io(AudioServerPlugInDriverRef driver, AudioObjectID device, AudioObjectID stream,
               UInt32, UInt32 op, UInt32 frames, const AudioServerPlugInIOCycleInfo* cycle,
               void* primary, void*) {
    const PinnedDevice pin(device);
    const auto& object = pin.object;
    if (driver != gDriver || !object.board) {
        return kAudioHardwareBadObjectError;
    }
    auto& board = *object.board;
    const bool input = op == kAudioServerPlugInIOOperationReadInput;
    if (!input && op != kAudioServerPlugInIOOperationWriteMix) {
        return kAudioHardwareUnsupportedOperationError;
    }
    if (stream != board.stream(object.engine(), input)) {
        return kAudioHardwareBadObjectError;
    }
    if (!frames) {
        return noErr;
    }
    if (!primary) {
        return kAudioHardwareIllegalOperationError;
    }
    auto* data = static_cast<float*>(primary);
    const double timestamp = input ? cycle->mInputTime.mSampleTime : cycle->mOutputTime.mSampleTime;
    const bool active = board.streamActive[object.engine()][input].load(std::memory_order_relaxed);
    if (!active || !(timestamp >= -0x1p52 && timestamp <= 0x1p52)) {
        if (input) {
            std::fill_n(data, static_cast<size_t>(frames) * board.channels, 0.0f);
        }
        return noErr;
    }
    const auto frame = static_cast<int64_t>(std::llround(timestamp));
    if (input) {
        board.incoming(object.engine()).read(frame - board.transferLatency, frames, data);
    } else {
        board.outgoing(object.engine()).write(frame, frames, data);
    }
    return noErr;
}

AudioServerPlugInDriverInterface gCallbacks = {
    nullptr, query_interface, add_ref, release, initialize, create_device, destroy_device,
    device_client, device_client, configuration_change, configuration_change,
    has_property, is_settable, get_size, get_data, set_data,
    start_io, stop_io, zero_time, will_do_io, io_boundary, do_io, io_boundary,
};

} // namespace

extern "C" __attribute__((visibility("default"))) void* cuttlefish_create(CFAllocatorRef, CFUUIDRef type) {
    if (!type || !CFEqual(type, kAudioServerPlugInTypeUUID)) {
        return nullptr;
    }
    add_ref(gDriver);
    return gDriver;
}
