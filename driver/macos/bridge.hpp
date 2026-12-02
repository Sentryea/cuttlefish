#pragma once

#include <algorithm>
#include <array>
#include <atomic>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <limits>
#include <memory>

namespace cuttlefish {

// A time-indexed PCM buffer allows independently scheduled HAL clients to read
// any available span. Reading never consumes a span for a different client.
class Bridge {
public:
    explicit Bridge(uint32_t channels)
        : channels_(channels), samples_(new float[kFrames * channels]) {
        // Touch the storage before any real-time callback can first use it.
        volatile float* pages = samples_.get();
        for (size_t i = 0; i < kFrames * channels; i += 4096 / sizeof(float)) {
            pages[i] = 0;
        }
        pages[kFrames * channels - 1] = 0;
    }

    void restart_writer() { session_.fetch_add(1, std::memory_order_release); }

    void write(int64_t frame, size_t count, const float* data) {
        // If a single call exceeds capacity, only its newest frames can be read.
        if (count > kFrames) {
            const size_t skip = count - kFrames;
            frame += static_cast<int64_t>(skip);
            data += skip * channels_;
            count = kFrames;
        }
        const uint64_t session = session_.load(std::memory_order_acquire);
        for_each_page(frame, count, [&](Page& page, size_t index, size_t offset,
                                       size_t span, size_t done) {
            if (page.busy.test_and_set(std::memory_order_acquire)) {
                return;
            }
            if (page.session <= session) {
                if (page.session != session) {
                    page.session = session;
                    page.frames.fill(kUnwritten);
                }
                std::memcpy(samples_.get() + index * channels_, data + done * channels_,
                            span * channels_ * sizeof(float));
                for (size_t j = 0; j < span; ++j) {
                    page.frames[offset + j] = frame + static_cast<int64_t>(done + j);
                }
            }
            page.busy.clear(std::memory_order_release);
        });
    }

    void read(int64_t frame, size_t count, float* data) {
        const uint64_t session = session_.load(std::memory_order_acquire);
        std::fill_n(data, count * channels_, 0.0f);
        for_each_page(frame, count, [&](Page& page, size_t index, size_t offset,
                                       size_t span, size_t done) {
            if (page.busy.test_and_set(std::memory_order_acquire)) {
                return;
            }
            // Copy contiguous valid runs. Gaps, wrapped slots and a writer
            // restarting on the same timeline leave silence in the output.
            if (page.session == session) {
                size_t next = 0;
                const auto valid = [&](size_t j) {
                    return page.frames[offset + j] == frame + static_cast<int64_t>(done + j);
                };
                while (next < span) {
                    if (!valid(next)) {
                        ++next;
                        continue;
                    }
                    const size_t first = next++;
                    while (next < span && valid(next)) {
                        ++next;
                    }
                    std::memcpy(data + (done + first) * channels_,
                                samples_.get() + (index + first) * channels_,
                                (next - first) * channels_ * sizeof(float));
                }
            }
            page.busy.clear(std::memory_order_release);
        });
    }

private:
    static constexpr size_t kFrames = 8192;
    static constexpr size_t kPageFrames = 64;
    static constexpr int64_t kUnwritten = std::numeric_limits<int64_t>::min();

    struct Page {
        std::atomic_flag busy = ATOMIC_FLAG_INIT;
        uint64_t session = 0;
        std::array<int64_t, kPageFrames> frames{};
    };

    template <typename Work>
    void for_each_page(int64_t frame, size_t count, Work&& work) {
        size_t done = 0;
        while (done < count) {
            const size_t index = (static_cast<uint64_t>(frame) + done) & (kFrames - 1);
            const size_t offset = index % kPageFrames;
            const size_t span = std::min(count - done, kPageFrames - offset);
            work(pages_[index / kPageFrames], index, offset, span, done);
            done += span;
        }
    }

    const uint32_t channels_;
    const std::unique_ptr<float[]> samples_;
    std::array<Page, kFrames / kPageFrames> pages_{};
    std::atomic<uint64_t> session_{1};
};

} // namespace cuttlefish
