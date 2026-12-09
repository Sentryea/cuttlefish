#pragma once

#ifdef _KERNEL_MODE
#include <basetsd.h>
#else
#include <stdint.h>
#endif

namespace cuttlefish {
#ifdef _KERNEL_MODE
using int16_t = INT16;
using uint16_t = UINT16;
using uint32_t = UINT32;
using uint64_t = UINT64;
#endif

constexpr uint32_t abi = 1;
constexpr uint32_t rate = 48000;
constexpr uint32_t channels = 2;
constexpr uint32_t max_frames = 512;
constexpr uint32_t max_devices = 16;
constexpr uint32_t name_units = 129;
constexpr uint32_t read_audio = 1;
constexpr uint32_t write_audio = 2;
constexpr uint32_t device_type = 0x8337;

// CTL_CODE for a METHOD_BUFFERED request. The same buffer holds input and output.
constexpr uint32_t ioctl(uint32_t function, uint32_t access) {
    return (device_type << 16) | (access << 14) | (function << 2);
}
constexpr uint32_t version = ioctl(0x800, 1);
constexpr uint32_t upsert = ioctl(0x801, 2);
constexpr uint32_t remove = ioctl(0x802, 2);
constexpr uint32_t exchange = ioctl(0x803, 3);

struct Upsert {
    uint64_t id;
    uint16_t name[name_units];
    uint16_t reserved[3];
};
struct Exchange {
    uint64_t id;
    uint32_t frames;
    uint32_t flags;
};

static_assert(sizeof(Upsert) == 272);
static_assert(sizeof(Exchange) == 16);

// The control device also validates callers other than the Rust client.
inline bool valid_name(const Upsert& request) {
    if (!request.id || request.reserved[0] || request.reserved[1] || request.reserved[2]) {
        return false;
    }
    uint32_t characters = 0;
    for (uint32_t i = 0; i < name_units; ++i) {
        uint16_t code = request.name[i];
        if (!code) {
            return characters != 0;
        }
        if (code < 0x20 || (code >= 0x7f && code <= 0x9f) || ++characters > 64) {
            return false;
        }
        if (code >= 0xd800 && code <= 0xdbff) {
            if (++i == name_units || request.name[i] < 0xdc00 || request.name[i] > 0xdfff) {
                return false;
            }
        } else if (code >= 0xdc00 && code <= 0xdfff) {
            return false;
        }
    }
    return false;
}
}
