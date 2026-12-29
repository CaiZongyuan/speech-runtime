#ifndef SPEECH_ASR_H
#define SPEECH_ASR_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Experimental synchronous native ASR. Build speech-ffi with --features tinyasr.
 * Serialize every operation, including release, on the creating worker thread.
 * Inference and model I/O can block. Keep them off the audio callback.
 * A serialized call on a different thread returns WRONG_THREAD and preserves
 * the handle. Concurrent calls and use after release are invalid. */
#define SPEECH_ASR_V1_VERSION 1u
typedef struct speech_asr_v1 speech_asr_v1;
typedef int32_t speech_asr_v1_status;
enum {
    SPEECH_ASR_V1_OK = 0,
    SPEECH_ASR_V1_VERSION_MISMATCH = 1,
    SPEECH_ASR_V1_INVALID_ARGUMENT = 2,
    SPEECH_ASR_V1_INVALID_FRAME = 3,
    SPEECH_ASR_V1_FAULTED = 6,
    SPEECH_ASR_V1_PANIC = 13,
    SPEECH_ASR_V1_EMPTY = 14,
    SPEECH_ASR_V1_DONE = 15,
    SPEECH_ASR_V1_INVALID_STATE = 21,
    SPEECH_ASR_V1_BACKPRESSURE = 23,
    SPEECH_ASR_V1_WRONG_THREAD = 25,
    SPEECH_ASR_V1_MODEL_ERROR = 26
};

typedef struct speech_asr_v1_jsonl {
    const char *data;
    size_t len; /* UTF-8 bytes including LF, excluding the trailing NUL. */
} speech_asr_v1_jsonl;

uint32_t speech_asr_v1_version(void);

/* Pass SPEECH_ASR_V1_VERSION and a NULL-initialized slot. Supply an absolute
 * model data directory and one of en, zh-Hans (also zh), zh-Hant as UTF-8
 * byte arrays without NUL. Both are borrowed until return. threads is 1..32.
 * The SDK checks pinned asset sizes and SHA-256 digests before native use.
 * The process selects trusted code by static linkage or SPEECH_TINYASR_LIBRARY.
 * MODEL_ERROR covers failed verification and library/model loading failures.
 * Success transfers one stream to the caller. On failure the slot is unchanged. */
speech_asr_v1_status speech_asr_v1_create(uint32_t version, const char *model_dir,
                                        size_t dir_len, const char *language, size_t language_len,
                                        uint32_t threads, speech_asr_v1 **slot);

/* Supply contiguous mono 16000 Hz PCM in one nonempty, aligned, initialized
 * array of finite floats in [-1, 1]. Lend it unchanged until return. Use
 * disjoint storage for inputs, handles and outputs. OK accepts the entire
 * block. INVALID_ARGUMENT, INVALID_FRAME and BACKPRESSURE consume zero samples.
 * Drain unread events before another push or finish. Start a fresh stream
 * after lost audio. A terminal stream rejects further PCM with INVALID_STATE. */
speech_asr_v1_status speech_asr_v1_push_f32(speech_asr_v1 *stream, const float *samples,
                                          size_t sample_count);

/* Finish flushes once through final. Cancel between calls drops the decoder
 * without flushing and appends cancelled after any pending observations.
 * Repeating either operation emits nothing further. Finish after cancellation
 * returns INVALID_STATE. Cancel after finish is a no-op. */
speech_asr_v1_status speech_asr_v1_finish(speech_asr_v1 *stream);
speech_asr_v1_status speech_asr_v1_cancel(speech_asr_v1 *stream);

/* OK writes one ordered SDK event. Read or copy its bytes before the next call
 * on this handle, including release. The handle owns the bytes. Other statuses
 * leave out untouched. EMPTY needs more input. DONE follows the last terminal
 * event. After FAULTED (decoder/transcript error) or PANIC, only release. */
speech_asr_v1_status speech_asr_v1_next_jsonl(speech_asr_v1 *stream, speech_asr_v1_jsonl *out);

/* Stop all users and return the unique handle before the owner thread exits.
 * Release abandons unfinished work, clears the slot and accepts *slot == NULL. */
speech_asr_v1_status speech_asr_v1_release(speech_asr_v1 **slot);

#ifdef __cplusplus
}
#endif
#endif
