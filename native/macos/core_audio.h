#ifndef CUTTLEFISH_NATIVE_H
#define CUTTLEFISH_NATIVE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

int sr_driver_present(void);

/* For a packaged application's physical input: 1 = may open, 0 = waiting
 * for the user's answer, -1 = denied/restricted. Never wait inside HAL. */
int sr_input_permission(void);

typedef struct {
    uint32_t sample_rate;
    uint32_t buffer_frames;
} sr_format;

/* 0 when absent, 1 for legacy 48000/512, 2 for a driver accepting per-board formats. */
int sr_driver_format_version(void);

/* Replace the driver's entire board. A zero count clears it. Names are UTF-8.
 * A NULL names[i] keeps the existing entry for ids[i], if any.
 * A 48000/512 entry uses the legacy manifest shape. */
int32_t sr_publish(const uint64_t *ids, const char *const *names,
                   const uint32_t *channels, const sr_format *formats, size_t count);

/* Wait for publication before configuring the two endpoints. Success means
 * their HAL stream formats, input latency and actual buffer frame sizes match.
 * Format errors can supply a UTF-8 diagnostic in error[capacity]. */
int32_t sr_configure_device(uint64_t id, uint32_t channels, sr_format format,
                            char *error, size_t capacity);

/* Exactly one buffer is non-NULL. Each has frames * channels interleaved float
 * samples and is borrowed for the duration of the real-time callback. The
 * callback can run during open, so user must already be initialized. On failure
 * the open functions leave *handle NULL and finish any in-flight callbacks. */
typedef void (*sr_io_callback)(void *user, const float *input, float *output,
                               uint32_t frames);

/* Open the hidden companion with the published format. The callback receives
 * the actual frame count from HAL. is_input selects the client direction. */
int32_t sr_open_engine(uint64_t id, int is_input, uint32_t channels, sr_format format,
                       sr_io_callback callback, void *user, void **handle,
                       char *error, size_t capacity);

/* macOS 14.4+. Capture stereo (L, R) at the rate returned in *sample_rate.
 * Retry 'nrdy' after the bundle connects to Core Audio or its process list settles.
 * A process list change for this bundle stops audio delivery. Close and reopen
 * the stream to pick up the current process objects.
 * The host app bundle supplies NSAudioCaptureUsageDescription in Info.plist. */
int32_t sr_open_application(const char *bundle_id, sr_io_callback callback,
                            void *user, void **handle, uint32_t *sample_rate);

/* System playback uses an exclusive stereo tap: exclude this engine's own output
 * so monitoring a system source cannot feed the tap back into itself. */
int sr_system_capture_available(void);
int32_t sr_open_system(sr_io_callback callback, void *user, void **handle, uint32_t *sample_rate);

/* Close once on a control thread, outside the callback. After it returns user
 * can be freed. Passing NULL is allowed. */
void sr_close(void *handle);

/* HAL device master volume in its own direction; a null requested value means read only. */
int32_t sr_device_volume(const char *uid, int input, const float *requested, float *actual, int *writable);

/* Visit regular running apps synchronously. Both UTF-8 strings are borrowed
 * until visit returns. A bundle ID is emitted at most once. */
void sr_list_apps(void (*visit)(void *user, const char *id, const char *name, const char *icon),
                  void *user);

#ifdef __cplusplus
}
#endif

#endif
