#ifndef SPEECH_PCM_H
#define SPEECH_PCM_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Experimental M0 host PCM validation. Use the matching header and library. */
#define SPEECH_PCM_V1_VERSION 1u
typedef struct speech_pcm_v1_stream speech_pcm_v1_stream;
typedef int32_t speech_pcm_v1_status;
enum {
    SPEECH_PCM_V1_OK = 0,
    SPEECH_PCM_V1_VERSION_MISMATCH = 1,
    SPEECH_PCM_V1_INVALID_ARGUMENT = 2,
    SPEECH_PCM_V1_INVALID_FRAME = 3,
    SPEECH_PCM_V1_ALREADY_ACTIVE = 4,
    SPEECH_PCM_V1_SUSPENDED = 5,
    SPEECH_PCM_V1_FAULTED = 6,
    SPEECH_PCM_V1_STOPPED = 7,
    SPEECH_PCM_V1_WRONG_CLOCK = 8,
    SPEECH_PCM_V1_MISSING_DISCONTINUITY = 9,
    SPEECH_PCM_V1_FORMAT_CHANGED = 10,
    SPEECH_PCM_V1_OVERLAPPING_FRAMES = 11,
    SPEECH_PCM_V1_NON_MONOTONIC_TIMESTAMP = 12,
    SPEECH_PCM_V1_PANIC = 13
};

typedef struct speech_pcm_v1_frame {
    uint64_t clock;
    uint64_t first_frame;  /* Offset in this clock. One frame spans all channels. */
    uint64_t timestamp_ns; /* Host monotonic time of the first frame. */
    uint32_t sample_rate;  /* Frames per second. */
    uint16_t channels;
    uint16_t discontinuity; /* 0 or 1. Mark forward gaps and the first block after resume. */
} speech_pcm_v1_frame;

uint32_t speech_pcm_v1_version(void);

/* Pass SPEECH_PCM_V1_VERSION and the address of a NULL-initialized pointer.
 * Success gives the caller one active stream. Serialize all calls per stream.
 * Stop callbacks before release, which clears the slot and accepts *slot == NULL.
 * Never use aliases after release. Create and release run off the audio thread.
 * On PANIC, only release the affected stream. Rust unwinds stay inside the ABI. */
speech_pcm_v1_status speech_pcm_v1_create(uint32_t version, uint64_t clock,
                                         speech_pcm_v1_stream **slot);
speech_pcm_v1_status speech_pcm_v1_release(speech_pcm_v1_stream **slot);

/* Borrow sample_count interleaved elements (across all channels) until return.
 * Supply one aligned, initialized, readable array, immutable during the call and
 * disjoint from the handle. Each call validates a whole nonempty block without
 * copying, allocating or retaining PCM. OK accepts sample_count / channels
 * frames. A validation error accepts zero and leaves the cursor ready to retry.
 * INVALID_FRAME covers bad rate, channels, length or overflowing end positions.
 * Keep format fixed per clock and timestamps strictly increasing across clocks. */
speech_pcm_v1_status speech_pcm_v1_accept_i16(speech_pcm_v1_stream *stream,
                                             speech_pcm_v1_frame frame,
                                             const int16_t *samples, size_t sample_count);
speech_pcm_v1_status speech_pcm_v1_accept_f32(speech_pcm_v1_stream *stream,
                                             speech_pcm_v1_frame frame,
                                             const float *samples, size_t sample_count);

enum {
    SPEECH_PCM_V1_INTERRUPTION = 1,
    SPEECH_PCM_V1_ROUTE_CHANGED = 2,
    SPEECH_PCM_V1_BACKGROUND = 3
};
enum {
    SPEECH_PCM_V1_PERMISSION_DENIED = 4,
    SPEECH_PCM_V1_DEVICE_LOST = 5,
    SPEECH_PCM_V1_DEVICE_FAILURE = 6
};

/* Suspend affects active streams only. A fault latches until reset, which stops
 * the stream. Resume a suspended or stopped stream with a strictly newer clock. */
speech_pcm_v1_status speech_pcm_v1_suspend(speech_pcm_v1_stream *stream, uint32_t reason);
speech_pcm_v1_status speech_pcm_v1_resume(speech_pcm_v1_stream *stream, uint64_t clock);
speech_pcm_v1_status speech_pcm_v1_fault(speech_pcm_v1_stream *stream, uint32_t cause);
speech_pcm_v1_status speech_pcm_v1_reset(speech_pcm_v1_stream *stream);

#ifdef __cplusplus
}
#endif
#endif
