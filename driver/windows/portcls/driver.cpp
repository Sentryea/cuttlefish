#include "sysvad.h"
#include "simple.h"
#include "driver.hpp"
#include "protocol.hpp"
#include "ring.hpp"
#include <wdmsec.h>
#include <initguid.h>
#include <devpkey.h>

NTSTATUS CreateMiniportTopologySYSVAD(PUNKNOWN*, REFCLSID, PUNKNOWN, POOL_FLAGS,
                                     PUNKNOWN, PVOID, PENDPOINT_MINIPAIR);
NTSTATUS CreateMiniportWaveRTSYSVAD(PUNKNOWN*, REFCLSID, PUNKNOWN, POOL_FLAGS,
                                   PUNKNOWN, PVOID, PENDPOINT_MINIPAIR);
NTSTATUS PropertyHandler_WaveFilter(PPCPROPERTY_REQUEST request);

namespace {
using namespace cuttlefish;
constexpr ULONG tag = 'tCuC';
constexpr ULONG frame_bytes = sizeof(Frame);
constexpr ULONG bridge_capacity = 4 * max_frames;

// Each direction has its own WaveRT filter. The audio engine in Windows mixes
// applications at the render pin and fans capture out to recording clients.
KSDATAFORMAT_WAVEFORMATEXTENSIBLE pcm = {
    {sizeof(pcm), 0, frame_bytes, 0, STATICGUIDOF(KSDATAFORMAT_TYPE_AUDIO),
     STATICGUIDOF(KSDATAFORMAT_SUBTYPE_PCM), STATICGUIDOF(KSDATAFORMAT_SPECIFIER_WAVEFORMATEX)},
    {{WAVE_FORMAT_EXTENSIBLE, channels, rate, rate * frame_bytes, frame_bytes, 16,
      sizeof(WAVEFORMATEXTENSIBLE) - sizeof(WAVEFORMATEX)},
     16, KSAUDIO_SPEAKER_STEREO, STATICGUIDOF(KSDATAFORMAT_SUBTYPE_PCM)}
};
MODE_AND_DEFAULT_FORMAT modes[] = {
    {STATIC_AUDIO_SIGNALPROCESSINGMODE_DEFAULT, &pcm.DataFormat},
    {STATIC_AUDIO_SIGNALPROCESSINGMODE_RAW, &pcm.DataFormat}
};
PIN_DEVICE_FORMATS_AND_MODES render_formats[] = {
    {SystemRenderPin, &pcm, 1, modes, ARRAYSIZE(modes)},
    {BridgePin, nullptr, 0, nullptr, 0}
};
PIN_DEVICE_FORMATS_AND_MODES capture_formats[] = {
    {BridgePin, nullptr, 0, nullptr, 0},
    {SystemCapturePin, &pcm, 1, modes, ARRAYSIZE(modes)}
};
KSDATARANGE_AUDIO stream_range = {
    {sizeof(stream_range), KSDATARANGE_ATTRIBUTES, frame_bytes, 0,
     STATICGUIDOF(KSDATAFORMAT_TYPE_AUDIO), STATICGUIDOF(KSDATAFORMAT_SUBTYPE_PCM),
     STATICGUIDOF(KSDATAFORMAT_SPECIFIER_WAVEFORMATEX)},
    channels, 16, 16, rate, rate
};
KSDATARANGE bridge_range = {
    sizeof(bridge_range), 0, 0, 0, STATICGUIDOF(KSDATAFORMAT_TYPE_AUDIO),
    STATICGUIDOF(KSDATAFORMAT_SUBTYPE_ANALOG), STATICGUIDOF(KSDATAFORMAT_SPECIFIER_NONE)
};
PKSDATARANGE stream_ranges[] = {
    &stream_range.DataRange, reinterpret_cast<PKSDATARANGE>(&PinDataRangeAttributeList)
};
PKSDATARANGE bridge_ranges[] = {&bridge_range};
PCPIN_DESCRIPTOR render_pins[] = {
    {1, 1, 0, nullptr,
     {0, nullptr, 0, nullptr, ARRAYSIZE(stream_ranges), stream_ranges,
      KSPIN_DATAFLOW_IN, KSPIN_COMMUNICATION_SINK, &KSCATEGORY_AUDIO, nullptr, 0}},
    {0, 0, 0, nullptr,
     {0, nullptr, 0, nullptr, ARRAYSIZE(bridge_ranges), bridge_ranges,
      KSPIN_DATAFLOW_OUT, KSPIN_COMMUNICATION_NONE, &KSCATEGORY_AUDIO, nullptr, 0}}
};
PCPIN_DESCRIPTOR capture_pins[] = {
    {0, 0, 0, nullptr,
     {0, nullptr, 0, nullptr, ARRAYSIZE(bridge_ranges), bridge_ranges,
      KSPIN_DATAFLOW_IN, KSPIN_COMMUNICATION_NONE, nullptr, nullptr, 0}},
    {1, 1, 0, nullptr,
     {0, nullptr, 0, nullptr, ARRAYSIZE(stream_ranges), stream_ranges,
      KSPIN_DATAFLOW_OUT, KSPIN_COMMUNICATION_SINK, &KSCATEGORY_AUDIO, nullptr, 0}}
};
PCNODE_DESCRIPTOR render_nodes[] = {{0, nullptr, &KSNODETYPE_DAC, nullptr}};
PCNODE_DESCRIPTOR capture_nodes[] = {{0, nullptr, &KSNODETYPE_ADC, nullptr}};
PCCONNECTION_DESCRIPTOR wave_connections[] = {{PCFILTER_NODE, 0, 0, 1}, {0, 0, PCFILTER_NODE, 1}};
PCPROPERTY_ITEM wave_properties[] = {
    {&KSPROPSETID_Pin, KSPROPERTY_PIN_PROPOSEDATAFORMAT,
     KSPROPERTY_TYPE_GET | KSPROPERTY_TYPE_SET | KSPROPERTY_TYPE_BASICSUPPORT, PropertyHandler_WaveFilter},
    {&KSPROPSETID_Pin, KSPROPERTY_PIN_PROPOSEDATAFORMAT2,
     KSPROPERTY_TYPE_GET | KSPROPERTY_TYPE_BASICSUPPORT, PropertyHandler_WaveFilter}
};
DEFINE_PCAUTOMATION_TABLE_PROP(wave_automation, wave_properties);
PCFILTER_DESCRIPTOR render_wave = {
    0, &wave_automation, sizeof(PCPIN_DESCRIPTOR), ARRAYSIZE(render_pins), render_pins,
    sizeof(PCNODE_DESCRIPTOR), ARRAYSIZE(render_nodes), render_nodes,
    ARRAYSIZE(wave_connections), wave_connections, 0, nullptr
};
PCFILTER_DESCRIPTOR capture_wave = {
    0, &wave_automation, sizeof(PCPIN_DESCRIPTOR), ARRAYSIZE(capture_pins), capture_pins,
    sizeof(PCNODE_DESCRIPTOR), ARRAYSIZE(capture_nodes), capture_nodes,
    ARRAYSIZE(wave_connections), wave_connections, 0, nullptr
};
PCPIN_DESCRIPTOR render_topology_pins[] = {
    {0, 0, 0, nullptr,
     {0, nullptr, 0, nullptr, ARRAYSIZE(bridge_ranges), bridge_ranges,
      KSPIN_DATAFLOW_IN, KSPIN_COMMUNICATION_NONE, &KSCATEGORY_AUDIO, nullptr, 0}},
    {0, 0, 0, nullptr,
     {0, nullptr, 0, nullptr, ARRAYSIZE(bridge_ranges), bridge_ranges,
      KSPIN_DATAFLOW_OUT, KSPIN_COMMUNICATION_NONE, &KSNODETYPE_LINE_CONNECTOR, nullptr, 0}}
};
PCPIN_DESCRIPTOR capture_topology_pins[] = {
    {0, 0, 0, nullptr,
     {0, nullptr, 0, nullptr, ARRAYSIZE(bridge_ranges), bridge_ranges,
      KSPIN_DATAFLOW_IN, KSPIN_COMMUNICATION_NONE, &KSNODETYPE_LINE_CONNECTOR, nullptr, 0}},
    {0, 0, 0, nullptr,
     {0, nullptr, 0, nullptr, ARRAYSIZE(bridge_ranges), bridge_ranges,
      KSPIN_DATAFLOW_OUT, KSPIN_COMMUNICATION_NONE, nullptr, nullptr, 0}}
};
PCCONNECTION_DESCRIPTOR topology_connection[] = {{PCFILTER_NODE, 0, PCFILTER_NODE, 1}};
PCFILTER_DESCRIPTOR render_topology = {
    0, nullptr, sizeof(PCPIN_DESCRIPTOR), ARRAYSIZE(render_topology_pins), render_topology_pins,
    0, 0, nullptr, ARRAYSIZE(topology_connection), topology_connection, 0, nullptr
};
PCFILTER_DESCRIPTOR capture_topology = {
    0, nullptr, sizeof(PCPIN_DESCRIPTOR), ARRAYSIZE(capture_topology_pins), capture_topology_pins,
    0, 0, nullptr, ARRAYSIZE(topology_connection), topology_connection, 0, nullptr
};
PHYSICALCONNECTIONTABLE render_connection[] = {{0, 1, CONNECTIONTYPE_WAVE_OUTPUT}};
PHYSICALCONNECTIONTABLE capture_connection[] = {{1, 0, CONNECTIONTYPE_TOPOLOGY_OUTPUT}};
WCHAR topology_template[] = L"CuttlefishTopology";
WCHAR wave_template[] = L"CuttlefishWave";

struct Endpoint {
    ENDPOINT_MINIPAIR pair;
    PCFILTER_DESCRIPTOR topology_descriptor;
    PCPIN_DESCRIPTOR topology_pins[2];
    WCHAR topology_ref[40];
    WCHAR wave_ref[40];
    UNICODE_STRING interface_path;
    PUNKNOWN topology;
    PUNKNOWN wave;
    bool connected;
};

struct Device {
    LONG references;
    uint64_t id;
    WCHAR name[name_units];
    GUID pin_name;
    HANDLE name_key;
    Endpoint render;
    Endpoint capture;
    KSPIN_LOCK audio_lock;
    bool active;
    Ring<bridge_capacity> to_engine;
    Ring<bridge_capacity> to_application;
};

const GUID control_class = {0x386a1aa3, 0x5472, 0x4666, {0xaf, 0x14, 0xc9, 0x31, 0xa2, 0xb6, 0xc4, 0x20}};
UNICODE_STRING kernel_name = RTL_CONSTANT_STRING(L"\\Device\\CuttlefishVirtualAudio");
UNICODE_STRING dos_name = RTL_CONSTANT_STRING(L"\\DosDevices\\Global\\CuttlefishVirtualAudio");
UNICODE_STRING security = RTL_CONSTANT_STRING(L"D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)");
PDEVICE_OBJECT control;
PDRIVER_DISPATCH portcls_dispatch[IRP_MJ_MAXIMUM_FUNCTION + 1];
KMUTEX control_mutex;
PFILE_OBJECT lease;
PDEVICE_OBJECT adapter_device;
PADAPTERCOMMON adapter;
Device* devices[max_devices];

class ControlLock {
public:
    ControlLock() { KeWaitForSingleObject(&control_mutex, Executive, KernelMode, FALSE, nullptr); }
    ~ControlLock() { KeReleaseMutex(&control_mutex, FALSE); }
    ControlLock(const ControlLock&) = delete;
    ControlLock& operator=(const ControlLock&) = delete;
};

void init_endpoint(Endpoint& e, const Device& device, bool capture) {
    const WCHAR direction = capture ? L'c' : L'r';
    RtlStringCchPrintfW(e.topology_ref, ARRAYSIZE(e.topology_ref), L"cf-v1-%016I64x-%c-t", device.id, direction);
    RtlStringCchPrintfW(e.wave_ref, ARRAYSIZE(e.wave_ref), L"cf-v1-%016I64x-%c-w", device.id, direction);
    e.topology_descriptor = capture ? capture_topology : render_topology;
    RtlCopyMemory(e.topology_pins, e.topology_descriptor.Pins, sizeof(e.topology_pins));
    e.topology_pins[capture ? 0 : 1].KsPinDescriptor.Name = &device.pin_name;
    e.topology_descriptor.Pins = e.topology_pins;
    e.pair = {
        capture ? eMicInDevice : eSpeakerDevice,
        e.topology_ref, topology_template, CreateMiniportTopologySYSVAD,
        &e.topology_descriptor, 0, nullptr,
        e.wave_ref, wave_template, CreateMiniportWaveRTSYSVAD,
        capture ? &capture_wave : &render_wave, 0, nullptr, channels,
        capture ? capture_formats : render_formats, 2,
        capture ? capture_connection : render_connection, 1,
        ENDPOINT_NO_FLAGS, nullptr, 0, nullptr
    };
}

NTSTATUS create_pin_name_key(Device& device) {
    // KS resolves the bridge pin's Name GUID under this adapter's software key.
    device.pin_name = {0x735781ca, 0xad28, 0x44f7, {}};
    RtlCopyMemory(device.pin_name.Data4, &device.id, sizeof(device.id));
    UNICODE_STRING guid_name;
    auto status = RtlStringFromGUID(device.pin_name, &guid_name);
    if (!NT_SUCCESS(status)) return status;

    HANDLE software;
    status = IoOpenDeviceRegistryKey(adapter->GetPhysicalDeviceObject(), PLUGPLAY_REGKEY_DRIVER,
                                     KEY_CREATE_SUB_KEY, &software);
    if (NT_SUCCESS(status)) {
        UNICODE_STRING categories_name = RTL_CONSTANT_STRING(L"MediaCategories");
        OBJECT_ATTRIBUTES attributes;
        InitializeObjectAttributes(&attributes, &categories_name,
                                   OBJ_CASE_INSENSITIVE | OBJ_KERNEL_HANDLE, software, nullptr);
        HANDLE categories;
        status = ZwCreateKey(&categories, KEY_CREATE_SUB_KEY, &attributes, 0, nullptr,
                             REG_OPTION_NON_VOLATILE, nullptr);
        if (NT_SUCCESS(status)) {
            InitializeObjectAttributes(&attributes, &guid_name,
                                       OBJ_CASE_INSENSITIVE | OBJ_KERNEL_HANDLE, categories, nullptr);
            status = ZwCreateKey(&device.name_key, KEY_SET_VALUE | DELETE, &attributes, 0, nullptr,
                                 REG_OPTION_VOLATILE, nullptr);
            ZwClose(categories);
        }
        ZwClose(software);
    }
    RtlFreeUnicodeString(&guid_name);
    return status;
}

NTSTATUS set_pin_name(HANDLE key, const WCHAR* name) {
    UNICODE_STRING value = RTL_CONSTANT_STRING(L"Name");
    UNICODE_STRING text;
    RtlInitUnicodeString(&text, name);
    return ZwSetValueKey(key, &value, 0, REG_SZ, text.Buffer, text.Length + sizeof(WCHAR));
}

NTSTATUS set_interface_name(UNICODE_STRING& path, const WCHAR* name) {
    UNICODE_STRING text;
    RtlInitUnicodeString(&text, name);
    return IoSetDeviceInterfacePropertyData(&path, &DEVPKEY_DeviceInterface_FriendlyName,
                                            LOCALE_NEUTRAL, PLUGPLAY_PROPERTY_PERSISTENT, DEVPROP_TYPE_STRING,
                                            text.Length + sizeof(WCHAR), text.Buffer);
}

NTSTATUS install(Endpoint& e, Device& device) {
    UNICODE_STRING reference;
    RtlInitUnicodeString(&reference, e.topology_ref);
    auto status = IoRegisterDeviceInterface(adapter->GetPhysicalDeviceObject(),
                                             &KSCATEGORY_AUDIO, &reference, &e.interface_path);
    if (!NT_SUCCESS(status)) return status;

    UNICODE_STRING text;
    RtlInitUnicodeString(&text, device.name);
    const SYSVAD_DEVPROPERTY friendly_name = {
        &DEVPKEY_DeviceInterface_FriendlyName, DEVPROP_TYPE_STRING,
        static_cast<ULONG>(text.Length + sizeof(WCHAR)), text.Buffer
    };
    auto& p = e.pair;
    status = adapter->InstallSubdevice(nullptr, p.TopoName, p.TemplateTopoName,
        CLSID_PortTopology, CLSID_PortTopology, p.TopoCreateCallback,
        1, &friendly_name, &device, &p, nullptr, IID_IPortTopology, nullptr, &e.topology, nullptr);
    if (!NT_SUCCESS(status)) return status;
    status = adapter->InstallSubdevice(nullptr, p.WaveName, p.TemplateWaveName,
        CLSID_PortWaveRT, CLSID_PortWaveRT, p.WaveCreateCallback,
        0, nullptr, &device, &p, nullptr, IID_IPortWaveRT, nullptr, &e.wave, nullptr);
    if (!NT_SUCCESS(status)) return status;
    status = adapter->ConnectTopologies(e.topology, e.wave, p.PhysicalConnections, p.PhysicalConnectionCount);
    e.connected = NT_SUCCESS(status);
    return status;
}

NTSTATUS unregister_port(PUNKNOWN& port, bool removing) {
    if (!port) return STATUS_SUCCESS;
    // On PnP removal PortCls destroys its own registrations. Each miniport
    // keeps the device and its registration names alive until it is released.
    const auto status = removing ? STATUS_SUCCESS : adapter->UnregisterSubdevice(port);
    if (NT_SUCCESS(status)) {
        port->Release();
        port = nullptr;
    }
    return status;
}

NTSTATUS uninstall(Endpoint& e, bool removing) {
    if (e.connected && !removing) {
        const auto& bridge = *e.pair.PhysicalConnections;
        PUNREGISTERPHYSICALCONNECTION api = nullptr;
        auto status = e.topology->QueryInterface(IID_IUnregisterPhysicalConnection,
                                                   reinterpret_cast<PVOID*>(&api));
        if (NT_SUCCESS(status)) {
            const bool render = bridge.eType == CONNECTIONTYPE_WAVE_OUTPUT;
            status = api->UnregisterPhysicalConnection(adapter_device,
                render ? e.wave : e.topology, render ? bridge.ulWave : bridge.ulTopology,
                render ? e.topology : e.wave, render ? bridge.ulTopology : bridge.ulWave);
            api->Release();
        }
        if (!NT_SUCCESS(status)) return status;
        e.connected = false;
    }
    const auto wave_status = unregister_port(e.wave, removing);
    const auto topo_status = unregister_port(e.topology, removing);
    if (!e.topology && e.interface_path.Buffer) {
        RtlFreeUnicodeString(&e.interface_path);
        e.interface_path = {};
    }
    return NT_SUCCESS(wave_status) ? topo_status : wave_status;
}

NTSTATUS erase(Device*& device, bool removing = false) {
    if (!device) return STATUS_SUCCESS;
    KIRQL irql;
    KeAcquireSpinLock(&device->audio_lock, &irql);
    device->active = false;
    device->to_engine.clear();
    device->to_application.clear();
    KeReleaseSpinLock(&device->audio_lock, irql);
    const auto capture_status = uninstall(device->capture, removing);
    const auto render_status = uninstall(device->render, removing);
    if (NT_SUCCESS(capture_status) && NT_SUCCESS(render_status)) {
        auto* previous = device;
        device = nullptr;
        if (previous->name_key) {
            ZwDeleteKey(previous->name_key);
            ZwClose(previous->name_key);
        }
        CuttlefishRelease(previous);
    }
    return NT_SUCCESS(capture_status) ? render_status : capture_status;
}

Device** find_device(uint64_t id) {
    for (auto& device : devices) {
        if (device && device->id == id) return &device;
    }
    return nullptr;
}

NTSTATUS rename_device(Device& device, const WCHAR* name) {
    if (wcscmp(name, device.name) == 0) return STATUS_SUCCESS;
    auto status = set_pin_name(device.name_key, name);
    if (!NT_SUCCESS(status)) return status;
    status = set_interface_name(device.render.interface_path, name);
    if (NT_SUCCESS(status)) {
        status = set_interface_name(device.capture.interface_path, name);
        if (!NT_SUCCESS(status)) set_interface_name(device.render.interface_path, device.name);
    }
    if (!NT_SUCCESS(status)) {
        set_pin_name(device.name_key, device.name);
        return status;
    }
    RtlStringCchCopyW(device.name, ARRAYSIZE(device.name), name);
    return STATUS_SUCCESS;
}

NTSTATUS publish_device(const Upsert& request) {
    const auto* name = reinterpret_cast<const WCHAR*>(request.name);
    auto** slot = find_device(request.id);
    if (slot) {
        if ((*slot)->active) return rename_device(**slot, name);
        const auto status = erase(*slot);
        if (!NT_SUCCESS(status)) return status;
    } else {
        for (auto& candidate : devices) {
            if (!candidate) {
                slot = &candidate;
                break;
            }
        }
        if (!slot) return STATUS_INSUFFICIENT_RESOURCES;
    }
    auto* device = static_cast<Device*>(ExAllocatePool2(POOL_FLAG_NON_PAGED, sizeof(Device), tag));
    if (!device) return STATUS_INSUFFICIENT_RESOURCES;
    *slot = device;
    device->references = 1;
    device->id = request.id;
    RtlStringCchCopyW(device->name, ARRAYSIZE(device->name), name);
    KeInitializeSpinLock(&device->audio_lock);
    auto status = create_pin_name_key(*device);
    if (NT_SUCCESS(status)) status = set_pin_name(device->name_key, device->name);
    if (NT_SUCCESS(status)) {
        init_endpoint(device->render, *device, false);
        init_endpoint(device->capture, *device, true);
        status = install(device->render, *device);
    }
    if (NT_SUCCESS(status)) status = install(device->capture, *device);
    if (NT_SUCCESS(status)) {
        KIRQL irql;
        KeAcquireSpinLock(&device->audio_lock, &irql);
        device->active = true;
        KeReleaseSpinLock(&device->audio_lock, irql);
    } else {
        erase(*slot);
    }
    return status;
}

NTSTATUS complete(PIRP irp, NTSTATUS status, ULONG_PTR information = 0) {
    irp->IoStatus.Status = status;
    irp->IoStatus.Information = information;
    IoCompleteRequest(irp, IO_NO_INCREMENT);
    return status;
}

NTSTATUS exchange_audio(const IO_STACK_LOCATION& stack, PVOID buffer, ULONG_PTR& bytes) {
    if (stack.Parameters.DeviceIoControl.InputBufferLength < sizeof(Exchange)) return STATUS_INVALID_PARAMETER;
    const auto request = *static_cast<Exchange*>(buffer);
    if (!request.id || !request.frames || request.frames > max_frames ||
        !request.flags || (request.flags & ~(read_audio | write_audio))) {
        return STATUS_INVALID_PARAMETER;
    }
    const ULONG size = request.frames * frame_bytes;
    const ULONG input = sizeof(Exchange) + ((request.flags & write_audio) ? size : 0);
    const ULONG output = (request.flags & read_audio) ? size : 0;
    if (stack.Parameters.DeviceIoControl.InputBufferLength != input ||
        stack.Parameters.DeviceIoControl.OutputBufferLength < output) {
        return STATUS_INVALID_PARAMETER;
    }
    auto** slot = find_device(request.id);
    if (!slot || !(*slot)->active) return STATUS_DEVICE_NOT_CONNECTED;
    auto& d = **slot;
    KIRQL irql;
    KeAcquireSpinLock(&d.audio_lock, &irql);
    if (request.flags & write_audio) {
        d.to_application.push(reinterpret_cast<const Frame*>(static_cast<Exchange*>(buffer) + 1), request.frames);
    }
    if (request.flags & read_audio) d.to_engine.pop(static_cast<Frame*>(buffer), request.frames);
    KeReleaseSpinLock(&d.audio_lock, irql);
    bytes = output;
    return STATUS_SUCCESS;
}

// The device interface and PortCls registration APIs run in a system thread.
void manage(PDEVICE_OBJECT, PVOID context) {
    auto* irp = static_cast<PIRP>(context);
    auto* work = static_cast<PIO_WORKITEM>(irp->Tail.Overlay.DriverContext[0]);
    auto* stack = IoGetCurrentIrpStackLocation(irp);
    NTSTATUS status = STATUS_DEVICE_NOT_CONNECTED;
    {
        ControlLock lock;
        if (stack->MajorFunction == IRP_MJ_CLEANUP) {
            if (lease == stack->FileObject) {
                for (auto& device : devices) erase(device);
                lease = nullptr;
            }
            status = STATUS_SUCCESS;
        } else if (adapter && lease == stack->FileObject) {
            if (stack->Parameters.DeviceIoControl.IoControlCode == upsert) {
                const auto* request = static_cast<Upsert*>(irp->AssociatedIrp.SystemBuffer);
                status = valid_name(*request) ? publish_device(*request) : STATUS_INVALID_PARAMETER;
            } else {
                const auto id = *static_cast<uint64_t*>(irp->AssociatedIrp.SystemBuffer);
                auto** slot = find_device(id);
                status = !id ? STATUS_INVALID_PARAMETER : slot ? erase(*slot) : STATUS_SUCCESS;
            }
        }
    }
    IoFreeWorkItem(work);
    complete(irp, status);
}

NTSTATUS queue_management(PIRP irp, PIO_WORKITEM work) {
    if (!work) return complete(irp, STATUS_INSUFFICIENT_RESOURCES);
    irp->Tail.Overlay.DriverContext[0] = work;
    IoMarkIrpPending(irp);
    IoQueueWorkItem(work, manage, DelayedWorkQueue, irp);
    return STATUS_PENDING;
}

NTSTATUS create_lease(PDEVICE_OBJECT object, PFILE_OBJECT file) {
    ControlLock lock;
    if (file->FileName.Length) return STATUS_OBJECT_NAME_NOT_FOUND;
    if (!adapter) return STATUS_DEVICE_NOT_READY;
    if (lease) return STATUS_SHARING_VIOLATION;
    // Reserve the cleanup work item while open can still fail cleanly.
    file->FsContext = IoAllocateWorkItem(object);
    if (!file->FsContext) return STATUS_INSUFFICIENT_RESOURCES;
    lease = file;
    return STATUS_SUCCESS;
}

_Dispatch_type_(IRP_MJ_DEVICE_CONTROL)
DRIVER_DISPATCH dispatch;
NTSTATUS dispatch(PDEVICE_OBJECT object, PIRP irp) {
    auto& stack = *IoGetCurrentIrpStackLocation(irp);
    if (object != control) return portcls_dispatch[stack.MajorFunction](object, irp);
    if (KeGetCurrentIrql() != PASSIVE_LEVEL) return complete(irp, STATUS_INVALID_DEVICE_STATE);
    switch (stack.MajorFunction) {
    case IRP_MJ_CREATE:
        return complete(irp, create_lease(object, stack.FileObject));
    case IRP_MJ_CLEANUP: {
        auto* work = static_cast<PIO_WORKITEM>(stack.FileObject->FsContext);
        stack.FileObject->FsContext = nullptr;
        return work ? queue_management(irp, work) : complete(irp, STATUS_SUCCESS);
    }
    case IRP_MJ_CLOSE:
        return complete(irp, STATUS_SUCCESS);
    case IRP_MJ_DEVICE_CONTROL:
        break;
    default:
        return complete(irp, STATUS_INVALID_DEVICE_REQUEST);
    }
    const auto& params = stack.Parameters.DeviceIoControl;
    if (params.IoControlCode == upsert || params.IoControlCode == cuttlefish::remove) {
        const ULONG expected = params.IoControlCode == upsert ? sizeof(Upsert) : sizeof(uint64_t);
        if (params.InputBufferLength != expected || params.OutputBufferLength != 0) {
            return complete(irp, STATUS_INVALID_PARAMETER);
        }
        return queue_management(irp, IoAllocateWorkItem(object));
    }
    ULONG_PTR bytes = 0;
    NTSTATUS status = STATUS_DEVICE_NOT_CONNECTED;
    {
        ControlLock lock;
        if (adapter && lease == stack.FileObject) {
            auto* buffer = irp->AssociatedIrp.SystemBuffer;
            switch (params.IoControlCode) {
            case version:
                if (params.InputBufferLength == 0 && params.OutputBufferLength >= sizeof(abi)) {
                    *static_cast<uint32_t*>(buffer) = abi;
                    bytes = sizeof(abi);
                    status = STATUS_SUCCESS;
                } else {
                    status = STATUS_INVALID_PARAMETER;
                }
                break;
            case exchange:
                status = exchange_audio(stack, buffer, bytes);
                break;
            default:
                status = STATUS_INVALID_DEVICE_REQUEST;
                break;
            }
        }
    }
    return complete(irp, status, bytes);
}
}

NTSTATUS CuttlefishInitialize(PDRIVER_OBJECT driver) {
    KeInitializeMutex(&control_mutex, 0);
    auto status = IoCreateDeviceSecure(driver, 0, &kernel_name, device_type,
        FILE_DEVICE_SECURE_OPEN, FALSE, &security, &control_class, &control);
    if (!NT_SUCCESS(status)) return status;
    status = IoCreateSymbolicLink(&dos_name, &kernel_name);
    if (!NT_SUCCESS(status)) {
        IoDeleteDevice(control);
        control = nullptr;
        return status;
    }
    for (ULONG i = 0; i <= IRP_MJ_MAXIMUM_FUNCTION; ++i) {
        portcls_dispatch[i] = driver->MajorFunction[i];
        driver->MajorFunction[i] = dispatch;
    }
    control->Flags &= ~DO_DEVICE_INITIALIZING;
    return STATUS_SUCCESS;
}

void CuttlefishUnload() {
    if (control) {
        IoDeleteSymbolicLink(&dos_name);
        IoDeleteDevice(control);
        control = nullptr;
    }
}

NTSTATUS CuttlefishStart(PDEVICE_OBJECT device, PADAPTERCOMMON common) {
    ControlLock lock;
    if (adapter || (adapter_device && adapter_device != device)) return STATUS_DEVICE_BUSY;
    adapter = common;
    adapter_device = device;
    return STATUS_SUCCESS;
}

void CuttlefishStop(PDEVICE_OBJECT device, bool removing) {
    ControlLock lock;
    if (adapter_device != device) return;
    if (adapter || removing) {
        for (auto& published : devices) erase(published, removing);
    }
    lease = nullptr;
    adapter = nullptr;
    // Keep failed stop registrations attached to this FDO for restart or removal.
    if (removing) adapter_device = nullptr;
}

void CuttlefishRetain(PVOID context) {
    if (context) InterlockedIncrement(&static_cast<Device*>(context)->references);
}

void CuttlefishRelease(PVOID context) {
    auto* device = static_cast<Device*>(context);
    if (device && InterlockedDecrement(&device->references) == 0) {
        ExFreePoolWithTag(device, tag);
    }
}

void CuttlefishClearRender(PVOID context) {
    auto* device = static_cast<Device*>(context);
    if (!device) return;
    KIRQL irql;
    KeAcquireSpinLock(&device->audio_lock, &irql);
    device->to_engine.clear();
    KeReleaseSpinLock(&device->audio_lock, irql);
}

void CuttlefishDma(PVOID context, bool capture, BYTE* buffer, ULONG bytes,
                  ULONGLONG linear_position, ULONGLONG displacement) {
    auto* device = static_cast<Device*>(context);
    if (!device || !buffer || !bytes || !displacement) return;
    // After a discontinuity, the DMA ring can hold at most one buffer of history.
    if (displacement > bytes) {
        linear_position += displacement - bytes;
        displacement = bytes;
    }
    ULONG remaining = static_cast<ULONG>(displacement);
    ULONG offset = static_cast<ULONG>(linear_position % bytes);
    KIRQL irql;
    KeAcquireSpinLock(&device->audio_lock, &irql);
    while (remaining) {
        const ULONG chunk = min(remaining, bytes - offset);
        auto* frames = reinterpret_cast<Frame*>(buffer + offset);
        if (capture) {
            if (device->active) device->to_application.pop(frames, chunk / frame_bytes);
            else RtlZeroMemory(frames, chunk);
        } else if (device->active) {
            device->to_engine.push(frames, chunk / frame_bytes);
        }
        remaining -= chunk;
        offset = 0;
    }
    KeReleaseSpinLock(&device->audio_lock, irql);
}
