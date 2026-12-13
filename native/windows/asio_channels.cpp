#include <windows.h>
#include <algorithm>
#include <cstring>
#include "asiosys.h"
#include "asio.h"
#include "asiodrivers.h"

extern AsioDrivers* asioDrivers;

extern "C" int cuttlefish_asio_channel_names(const char* driver, int input, char (*names)[128], int capacity) {
    char current[64]{};
    if (!asioDrivers || !asioDrivers->getCurrentDriverName(current) || std::strcmp(current, driver) != 0) return -1;
    long inputs = 0, outputs = 0;
    if (ASIOGetChannels(&inputs, &outputs) != ASE_OK) return -1;
    const auto count = std::clamp(input ? inputs : outputs, 0L, static_cast<long>(capacity));
    for (long channel = 0; channel < count; ++channel) {
        names[channel][0] = 0;
        ASIOChannelInfo info{};
        info.channel = channel;
        info.isInput = input ? ASIOTrue : ASIOFalse;
        if (ASIOGetChannelInfo(&info) != ASE_OK) continue;
        info.name[sizeof(info.name) - 1] = 0;
        const auto length = static_cast<int>(std::strlen(info.name));
        if (!length) continue;
        wchar_t wide[32]{};
        auto converted = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, info.name, length, wide, 32);
        if (!converted) converted = MultiByteToWideChar(CP_ACP, 0, info.name, length, wide, 32);
        if (converted) {
            const auto bytes = WideCharToMultiByte(CP_UTF8, 0, wide, converted, names[channel], 127, nullptr, nullptr);
            names[channel][bytes] = 0;
        }
    }
    return static_cast<int>(count);
}
