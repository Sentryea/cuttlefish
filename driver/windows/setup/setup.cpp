#define UNICODE
#define _UNICODE
#include <windows.h>
#include <initguid.h>
#include <devguid.h>
#include <devpkey.h>
#include <setupapi.h>
#include <newdev.h>
#include <shlobj.h>
#include <knownfolders.h>
#include <softpub.h>
#include <wintrust.h>
#include <objbase.h>
#include <string>
#include <vector>

namespace {
constexpr wchar_t hardware[] = L"ROOT\\CuttlefishVirtualAudio";
constexpr wchar_t inf_name[] = L"CuttlefishVirtualAudio.inf";
constexpr wchar_t sys_name[] = L"CuttlefishVirtualAudio.sys";
constexpr wchar_t cat_name[] = L"CuttlefishVirtualAudio.cat";
constexpr wchar_t title[] = L"cuttlefish Virtual Audio";
constexpr DWORD status_base = 0xCF00;
using Path = std::wstring;

void check(BOOL ok) {
    if (!ok) {
        const DWORD error = GetLastError();
        throw error ? error : DWORD(ERROR_GEN_FAILURE);
    }
}
bool equal(const wchar_t* left, const wchar_t* right) {
    return CompareStringOrdinal(left, -1, right, -1, TRUE) == CSTR_EQUAL;
}
Path image_path() {
    std::vector<wchar_t> buffer(32768);
    const auto size = GetModuleFileNameW(nullptr, buffer.data(), static_cast<DWORD>(buffer.size()));
    check(size != 0 && size < buffer.size());
    return {buffer.data(), size};
}
Path catalog_path() {
    const auto image = image_path();
    return image.substr(0, image.find_last_of(L'\\') + 1) + cat_name;
}
std::vector<BYTE> catalog_members(DWORD kind, const void* source) {
    HCRYPTMSG msg = nullptr;
    if (!CryptQueryObject(kind, source, CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED,
        CERT_QUERY_FORMAT_FLAG_BINARY, 0, nullptr, nullptr, nullptr, nullptr, &msg, nullptr)) return {};
    DWORD size = 0;
    std::vector<BYTE> content;
    if (CryptMsgGetParam(msg, CMSG_CONTENT_PARAM, 0, nullptr, &size) && size && size <= 1024 * 1024) {
        content.resize(size);
        if (!CryptMsgGetParam(msg, CMSG_CONTENT_PARAM, 0, content.data(), &size)) content.clear();
    }
    CryptMsgClose(msg);
    return content;
}
LONG catalog_trust(const Path& path) {
    WINTRUST_FILE_INFO file{sizeof(file)};
    file.pcwszFilePath = path.c_str();
    WINTRUST_DATA data{sizeof(data)};
    data.dwUIChoice = WTD_UI_NONE;
    data.fdwRevocationChecks = WTD_REVOKE_NONE;
    data.dwUnionChoice = WTD_CHOICE_FILE;
    data.pFile = &file;
    data.dwProvFlags = WTD_CACHE_ONLY_URL_RETRIEVAL;
    GUID policy = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    const auto trust = WinVerifyTrust(nullptr, &policy, &data);
    if (trust != ERROR_SUCCESS) return trust;
    const auto resource = FindResourceW(nullptr, MAKEINTRESOURCEW(103), RT_RCDATA);
    if (!resource) return TRUST_E_BAD_DIGEST;
    CRYPT_DATA_BLOB embedded{SizeofResource(nullptr, resource),
        static_cast<BYTE*>(LockResource(LoadResource(nullptr, resource)))};
    const auto expected = catalog_members(CERT_QUERY_OBJECT_BLOB, &embedded);
    return !expected.empty() && expected == catalog_members(CERT_QUERY_OBJECT_FILE, path.c_str())
        ? ERROR_SUCCESS : TRUST_E_BAD_DIGEST;
}

struct Devices {
    HDEVINFO set = SetupDiGetClassDevsW(nullptr, L"ROOT", nullptr, DIGCF_ALLCLASSES);
    std::vector<SP_DEVINFO_DATA> roots;
    Devices() {
        check(set != INVALID_HANDLE_VALUE);
        for (DWORD index = 0;; ++index) {
            SP_DEVINFO_DATA node{sizeof(node)};
            if (!SetupDiEnumDeviceInfo(set, index, &node)) {
                if (GetLastError() == ERROR_NO_MORE_ITEMS) break;
                throw GetLastError();
            }
            if (!IsEqualGUID(node.ClassGuid, GUID_DEVCLASS_MEDIA) &&
                !IsEqualGUID(node.ClassGuid, GUID_DEVCLASS_UNKNOWN) && !IsEqualGUID(node.ClassGuid, GUID_NULL)) continue;
            DWORD type = 0, size = 0;
            if (!SetupDiGetDeviceRegistryPropertyW(set, &node, SPDRP_HARDWAREID, &type, nullptr, 0, &size)) {
                auto error = GetLastError();
                if (error == ERROR_INVALID_DATA) continue;
                if (error != ERROR_INSUFFICIENT_BUFFER) throw error;
            }
            std::vector<wchar_t> ids(size / sizeof(wchar_t) + 2);
            check(SetupDiGetDeviceRegistryPropertyW(set, &node, SPDRP_HARDWAREID, &type,
                reinterpret_cast<BYTE*>(ids.data()), size, nullptr));
            if (type != REG_MULTI_SZ) continue;
            for (auto id = ids.data(); *id; id += wcslen(id) + 1) {
                if (equal(id, hardware)) { roots.push_back(node); break; }
            }
        }
    }
    ~Devices() { SetupDiDestroyDeviceInfoList(set); }
    bool bound_to(SP_DEVINFO_DATA& node, PCWSTR published) {
        wchar_t bound[MAX_PATH]{};
        DEVPROPTYPE type = 0;
        const auto slash = wcsrchr(published, L'\\');
        return slash && SetupDiGetDevicePropertyW(set, &node, &DEVPKEY_Device_DriverInfPath,
            &type, reinterpret_cast<BYTE*>(bound), sizeof(bound), nullptr, 0) &&
            type == DEVPROP_TYPE_STRING && equal(bound, slash + 1);
    }
    SP_DEVINFO_DATA create() {
        SP_DEVINFO_DATA node{sizeof(node)};
        check(SetupDiCreateDeviceInfoW(set, L"MEDIA", &GUID_DEVCLASS_MEDIA, title, nullptr, DICD_GENERATE_ID, &node));
        constexpr wchar_t ids[] = L"ROOT\\CuttlefishVirtualAudio\0";
        check(SetupDiSetDeviceRegistryPropertyW(set, &node, SPDRP_HARDWAREID,
            reinterpret_cast<const BYTE*>(ids), sizeof(ids)));
        check(SetupDiCallClassInstaller(DIF_REGISTERDEVICE, set, &node));
        return node;
    }
};

bool our_inf(const Path& file) {
    HINF inf = SetupOpenInfFileW(file.c_str(), L"MEDIA", INF_STYLE_WIN4, nullptr);
    if (inf == INVALID_HANDLE_VALUE) return false;
    auto field = [inf](PCWSTR section, PCWSTR key, DWORD index, PCWSTR expected) {
        INFCONTEXT context{};
        wchar_t value[256]{};
        return SetupFindFirstLineW(inf, section, key, &context) &&
            SetupGetStringFieldW(&context, index, value, ARRAYSIZE(value), nullptr) && equal(value, expected);
    };
    bool ours = field(L"Version", L"Provider", 1, L"cuttlefish") &&
        field(L"Version", L"CatalogFile", 1, cat_name) &&
        field(L"Install.NT.Services", L"AddService", 1, L"CuttlefishVirtualAudio") &&
        field(L"Models.NTamd64.10.0...19041", nullptr, 2, hardware);
    SetupCloseInfFile(inf);
    return ours;
}
std::vector<Path> packages() {
    wchar_t windows[MAX_PATH];
    const auto count = GetSystemWindowsDirectoryW(windows, ARRAYSIZE(windows));
    check(count && count < ARRAYSIZE(windows));
    Path directory = Path(windows) + L"\\INF\\";
    std::vector<Path> result;
    WIN32_FIND_DATAW entry{};
    auto search = FindFirstFileW((directory + L"oem*.inf").c_str(), &entry);
    if (search == INVALID_HANDLE_VALUE) {
        if (GetLastError() == ERROR_FILE_NOT_FOUND) return result;
        throw GetLastError();
    }
    do {
        const Path name = entry.cFileName;
        const auto end = name.find_last_of(L'.');
        if (end <= 3 || name.find_first_not_of(L"0123456789", 3) != end) continue;
        if (our_inf(directory + name)) result.push_back(directory + name);
    } while (FindNextFileW(search, &entry));
    const auto last = GetLastError();
    FindClose(search);
    if (last != ERROR_NO_MORE_FILES) throw last;
    return result;
}

struct Stage {
    Path dir;
    Stage() {
        PWSTR programs = nullptr;
        HRESULT hr = SHGetKnownFolderPath(FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, nullptr, &programs);
        if (FAILED(hr)) throw static_cast<DWORD>(hr);
        Path parent(programs);
        CoTaskMemFree(programs);
        GUID guid{};
        hr = CoCreateGuid(&guid);
        if (FAILED(hr)) throw static_cast<DWORD>(hr);
        wchar_t unique[40]{};
        StringFromGUID2(guid, unique, ARRAYSIZE(unique));
        dir = parent + L"\\cuttlefish-setup-" + unique;
        check(CreateDirectoryW(dir.c_str(), nullptr));
    }
    Path path(PCWSTR name) const { return dir + L"\\" + name; }
    void resource(WORD id, PCWSTR name) const {
        auto source = FindResourceW(nullptr, MAKEINTRESOURCEW(id), RT_RCDATA);
        check(source != nullptr);
        const auto size = SizeofResource(nullptr, source);
        const auto bytes = LockResource(LoadResource(nullptr, source));
        check(size != 0 && bytes != nullptr);
        HANDLE file = CreateFileW(path(name).c_str(), GENERIC_WRITE, 0, nullptr, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, nullptr);
        check(file != INVALID_HANDLE_VALUE);
        DWORD written = 0;
        const DWORD error = WriteFile(file, bytes, size, &written, nullptr) ? ERROR_SUCCESS : GetLastError();
        CloseHandle(file);
        if (error || written != size) throw (error ? error : DWORD(ERROR_WRITE_FAULT));
    }
    ~Stage() {
        for (auto name : {cat_name, inf_name, sys_name}) DeleteFileW(path(name).c_str());
        RemoveDirectoryW(dir.c_str());
    }
};

DWORD install() {
    Stage stage;
    stage.resource(101, inf_name);
    stage.resource(102, sys_name);
    check(CopyFileW(catalog_path().c_str(), stage.path(cat_name).c_str(), TRUE));
    const auto trust = catalog_trust(stage.path(cat_name));
    if (trust != ERROR_SUCCESS) throw static_cast<DWORD>(trust);
    const auto inf = stage.path(inf_name);
    if (!our_inf(inf)) throw DWORD(ERROR_INVALID_DATA);
    Devices devices;
    if (devices.roots.size() > 1) throw DWORD(ERROR_DUP_NAME);
    wchar_t published[MAX_PATH]{};
    auto copied = SetupCopyOEMInfW(inf.c_str(), nullptr, SPOST_PATH, SP_COPY_NOOVERWRITE,
        published, ARRAYSIZE(published), nullptr, nullptr);
    if (!copied && GetLastError() != ERROR_FILE_EXISTS) throw GetLastError();
    SP_DEVINFO_DATA added{};
    BOOL reboot = FALSE;
    try {
        if (devices.roots.empty()) added = devices.create();
        if (!UpdateDriverForPlugAndPlayDevicesW(nullptr, hardware, inf.c_str(), INSTALLFLAG_NONINTERACTIVE, &reboot)) {
            const DWORD error = GetLastError();
            if (error != ERROR_NO_MORE_ITEMS ||
                !devices.bound_to(added.cbSize ? added : devices.roots.front(), published)) throw error;
        }
    } catch (...) {
        if (added.cbSize) DiUninstallDevice(nullptr, devices.set, &added, 0, &reboot);
        if (copied && our_inf(published)) {
            const wchar_t* name = wcsrchr(published, L'\\');
            if (name) SetupUninstallOEMInfW(name + 1, 0, nullptr);
        }
        throw;
    }
    return reboot ? ERROR_SUCCESS_REBOOT_REQUIRED : ERROR_SUCCESS;
}
DWORD uninstall() {
    const auto installed = packages();
    Devices devices;
    bool reboot = false;
    for (auto& node : devices.roots) {
        BOOL pending = FALSE;
        check(DiUninstallDevice(nullptr, devices.set, &node, 0, &pending));
        reboot |= pending != FALSE;
    }
    for (const auto& published : installed) {
        BOOL pending = FALSE;
        wchar_t store[MAX_PATH]{};
        check(SetupGetInfDriverStoreLocationW(published.c_str(), nullptr, nullptr, store, ARRAYSIZE(store), nullptr));
        check(DiUninstallDriverW(nullptr, store, 0, &pending));
        reboot |= pending != FALSE;
    }
    return reboot ? ERROR_SUCCESS_REBOOT_REQUIRED : ERROR_SUCCESS;
}
DWORD elevated(bool adding) {
    if (!IsUserAnAdmin()) return ERROR_ELEVATION_REQUIRED;
    HANDLE lock = CreateMutexW(nullptr, TRUE, L"Global\\cuttlefish.driver-setup.v1");
    check(lock != nullptr);
    if (GetLastError() == ERROR_ALREADY_EXISTS) { CloseHandle(lock); return ERROR_BUSY; }
    DWORD result = adding ? install() : uninstall();
    CloseHandle(lock);
    return result;
}
DWORD request(bool adding) {
    if (adding && catalog_trust(catalog_path()) != ERROR_SUCCESS) return static_cast<DWORD>(TRUST_E_SUBJECT_NOT_TRUSTED);
    if (IsUserAnAdmin()) return elevated(adding);
    const auto image = image_path();
    SHELLEXECUTEINFOW launch{sizeof(launch)};
    launch.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
    launch.lpVerb = L"runas";
    launch.lpFile = image.c_str();
    launch.lpParameters = adding ? L"apply-install" : L"apply-uninstall";
    launch.nShow = SW_SHOWNORMAL;
    check(ShellExecuteExW(&launch));
    DWORD result = ERROR_GEN_FAILURE;
    check(WaitForSingleObject(launch.hProcess, INFINITE) == WAIT_OBJECT_0);
    check(GetExitCodeProcess(launch.hProcess, &result));
    CloseHandle(launch.hProcess);
    return result;
}
DWORD inspect() {
    Devices devices;
    const auto installed = packages();
    DWORD state = devices.roots.empty() && installed.empty() ? 0 : 2;
    if (devices.roots.size() == 1) {
        for (const auto& inf : installed) {
            if (devices.bound_to(devices.roots.front(), inf.c_str())) { state = 1; break; }
        }
    }
    return status_base + state + (catalog_trust(catalog_path()) == ERROR_SUCCESS ? 4 : 0);
}
}

int WINAPI wWinMain(HINSTANCE, HINSTANCE, PWSTR, int) {
    SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    int count = 0;
    auto args = CommandLineToArgvW(GetCommandLineW(), &count);
    if (!args || count > 2) { LocalFree(args); return ERROR_INVALID_PARAMETER; }
    const bool interactive = count == 1;
    const Path argument = interactive ? L"" : args[1];
    LocalFree(args);
    const auto command = argument.c_str();
    DWORD result = ERROR_INVALID_PARAMETER;
    try {
        if (equal(command, L"status")) return static_cast<int>(inspect());
        if (equal(command, L"apply-install")) return static_cast<int>(elevated(true));
        if (equal(command, L"apply-uninstall")) return static_cast<int>(elevated(false));
        if (interactive) {
            const bool adding = (inspect() - status_base) % 4 == 0;
            if (MessageBoxW(nullptr, adding ? L"Install the cuttlefish virtual audio driver?" :
                L"Remove only the cuttlefish virtual audio driver? Its endpoints will go offline. Saved boards are kept.",
                title, MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2) != IDYES) return ERROR_CANCELLED;
            result = request(adding);
        } else if (equal(command, L"install") || equal(command, L"uninstall")) {
            result = request(equal(command, L"install"));
        }
    } catch (DWORD error) {
        result = error;
    } catch (...) {
        result = ERROR_GEN_FAILURE;
    }
    if (interactive && result != ERROR_CANCELLED) {
        const Path message = result == ERROR_SUCCESS ? L"Driver operation completed." :
            result == ERROR_SUCCESS_REBOOT_REQUIRED ? L"Restart Windows to finish the driver operation." :
            L"Driver operation failed (" + std::to_wstring(result) + L"). Check the signed package and Windows SetupAPI log.";
        MessageBoxW(nullptr, message.c_str(), title, result == 0 ? MB_ICONINFORMATION : MB_ICONWARNING);
    }
    return static_cast<int>(result);
}
