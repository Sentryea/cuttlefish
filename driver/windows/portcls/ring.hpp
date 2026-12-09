#pragma once

#include "protocol.hpp"

namespace cuttlefish {
struct Frame {
    int16_t left;
    int16_t right;
};
static_assert(sizeof(Frame) == 4);

// One producer and one consumer, serialized by the owning endpoint's spin lock.
// During a stall retain only the newest audio. An underrun delivers silence.
template<uint32_t Capacity> struct Ring {
    static_assert(Capacity > 0);
    Frame data[Capacity];
    uint32_t first;
    uint32_t size;

    void clear() { first = size = 0; }

    void push(const Frame* source, uint32_t frames) {
        if (frames >= Capacity) {
            source += frames - Capacity;
            frames = Capacity;
            clear();
        } else if (size + frames > Capacity) {
            const auto discard = size + frames - Capacity;
            first = (first + discard) % Capacity;
            size -= discard;
        }
        for (uint32_t i = 0; i < frames; ++i) {
            data[(first + size + i) % Capacity] = source[i];
        }
        size += frames;
    }

    void pop(Frame* destination, uint32_t frames) {
        const auto available = frames < size ? frames : size;
        for (uint32_t i = 0; i < available; ++i) {
            destination[i] = data[(first + i) % Capacity];
        }
        for (uint32_t i = available; i < frames; ++i) {
            destination[i] = {};
        }
        first = (first + available) % Capacity;
        size -= available;
    }
};
}
