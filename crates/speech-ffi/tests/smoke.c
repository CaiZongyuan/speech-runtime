#include "speech_pcm.h"
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>

#define EXPECT(call, expected) expect((call), (expected), #call, #expected, __LINE__)

static void expect(int64_t actual, int64_t expected, const char *call, const char *name, int line) {
    if (actual != expected) {
        fprintf(stderr, "line %d: %s returned %" PRId64 ", expected %s\n", line, call, actual, name);
        exit(EXIT_FAILURE);
    }
    printf("%s -> %s\n", call, name);
}

int main(void) {
    speech_pcm_v1_stream *stream = NULL;
    speech_pcm_v1_frame frame = {7, 0, 0, 16000, 1, 0};
    int16_t mono[160] = {0};
    float stereo[960] = {0};

    EXPECT(speech_pcm_v1_version(), SPEECH_PCM_V1_VERSION);
    EXPECT(speech_pcm_v1_create(0, 7, &stream), SPEECH_PCM_V1_VERSION_MISMATCH);
    EXPECT(stream == NULL, 1);
    EXPECT(speech_pcm_v1_create(SPEECH_PCM_V1_VERSION, 7, &stream), SPEECH_PCM_V1_OK);
    EXPECT(speech_pcm_v1_create(SPEECH_PCM_V1_VERSION, 7, &stream), SPEECH_PCM_V1_INVALID_ARGUMENT);
    EXPECT(speech_pcm_v1_resume(stream, 8), SPEECH_PCM_V1_ALREADY_ACTIVE);
    EXPECT(speech_pcm_v1_accept_i16(stream, frame, NULL, 160), SPEECH_PCM_V1_INVALID_ARGUMENT);
    EXPECT(speech_pcm_v1_accept_i16(stream, frame, mono, 160), SPEECH_PCM_V1_OK);
    mono[0] = 123;
    EXPECT(speech_pcm_v1_accept_i16(stream, frame, mono, 160), SPEECH_PCM_V1_OVERLAPPING_FRAMES);

    EXPECT(speech_pcm_v1_suspend(stream, 0), SPEECH_PCM_V1_INVALID_ARGUMENT);
    EXPECT(speech_pcm_v1_suspend(stream, SPEECH_PCM_V1_INTERRUPTION), SPEECH_PCM_V1_OK);
    EXPECT(speech_pcm_v1_accept_i16(stream, frame, mono, 160), SPEECH_PCM_V1_SUSPENDED);
    EXPECT(speech_pcm_v1_resume(stream, 7), SPEECH_PCM_V1_WRONG_CLOCK);
    EXPECT(speech_pcm_v1_resume(stream, 8), SPEECH_PCM_V1_OK);
    EXPECT(speech_pcm_v1_accept_i16(stream, frame, mono, 160), SPEECH_PCM_V1_WRONG_CLOCK);

    frame.clock = 8;
    frame.timestamp_ns = 10000000;
    frame.sample_rate = 48000;
    frame.channels = 2;
    EXPECT(speech_pcm_v1_accept_f32(stream, frame, stereo, 959), SPEECH_PCM_V1_INVALID_FRAME);
    EXPECT(speech_pcm_v1_accept_f32(stream, frame, stereo, 960), SPEECH_PCM_V1_MISSING_DISCONTINUITY);
    frame.discontinuity = 2;
    EXPECT(speech_pcm_v1_accept_f32(stream, frame, stereo, 960), SPEECH_PCM_V1_INVALID_ARGUMENT);
    frame.discontinuity = 1;
    EXPECT(speech_pcm_v1_accept_f32(stream, frame, stereo, 960), SPEECH_PCM_V1_OK);
    frame.discontinuity = 0;
    frame.first_frame = 480;
    frame.timestamp_ns = 20000000;
    EXPECT(speech_pcm_v1_accept_i16(stream, frame, mono, 160), SPEECH_PCM_V1_FORMAT_CHANGED);
    EXPECT(speech_pcm_v1_accept_f32(stream, frame, stereo, 960), SPEECH_PCM_V1_OK);

    EXPECT(speech_pcm_v1_fault(stream, 0), SPEECH_PCM_V1_INVALID_ARGUMENT);
    EXPECT(speech_pcm_v1_fault(stream, SPEECH_PCM_V1_DEVICE_LOST), SPEECH_PCM_V1_OK);
    EXPECT(speech_pcm_v1_resume(stream, 9), SPEECH_PCM_V1_FAULTED);
    EXPECT(speech_pcm_v1_reset(stream), SPEECH_PCM_V1_OK);
    EXPECT(speech_pcm_v1_accept_f32(stream, frame, stereo, 960), SPEECH_PCM_V1_STOPPED);
    EXPECT(speech_pcm_v1_resume(stream, 9), SPEECH_PCM_V1_OK);
    frame.clock = 9;
    frame.discontinuity = 1;
    EXPECT(speech_pcm_v1_accept_f32(stream, frame, stereo, 960), SPEECH_PCM_V1_NON_MONOTONIC_TIMESTAMP);
    frame.timestamp_ns = 30000000;
    EXPECT(speech_pcm_v1_accept_f32(stream, frame, stereo, 960), SPEECH_PCM_V1_OK);
    EXPECT(speech_pcm_v1_release(&stream), SPEECH_PCM_V1_OK);
    EXPECT(stream == NULL, 1);
    EXPECT(speech_pcm_v1_reset(stream), SPEECH_PCM_V1_INVALID_ARGUMENT);
    EXPECT(speech_pcm_v1_release(&stream), SPEECH_PCM_V1_OK);
    return EXIT_SUCCESS;
}
