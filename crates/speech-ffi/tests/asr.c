/* C11 caller for the synthetic speech fixtures in docs/ASR.md. Write only
 * the completed recognition session's JSONL to stdout. */
#include "speech_asr.h"
#include <inttypes.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CHECK(test) do { if (!(test)) { \
    fprintf(stderr, "line %d: %s failed\n", __LINE__, #test); exit(EXIT_FAILURE); \
} } while (0)
#define OK(call) do { speech_asr_v1_status result = (call); if (result != SPEECH_ASR_V1_OK) { \
    fprintf(stderr, "line %d: %s returned %d\n", __LINE__, #call, (int)result); exit(EXIT_FAILURE); \
} } while (0)

static uint64_t samples, sequence;
static int partial, commit, final_seen;

static void drain(speech_asr_v1 *stream, speech_asr_v1_status expected) {
    speech_asr_v1_jsonl line;
    speech_asr_v1_status status;
    while ((status = speech_asr_v1_next_jsonl(stream, &line)) == SPEECH_ASR_V1_OK) {
        char field[64];
        CHECK(!final_seen && line.len > 1 && line.data[line.len - 1] == '\n');
        CHECK(strlen(line.data) == line.len);
        snprintf(field, sizeof(field), "\"sequence\":%" PRIu64 ",", ++sequence);
        CHECK(strstr(line.data, field));
        snprintf(field, sizeof(field), "\"source_time_ns\":%" PRIu64 ",", samples * 62500);
        CHECK(strstr(line.data, field));
        if (strstr(line.data, "\"type\":\"partial\"") && !strstr(line.data, "\"raw_text\":\"\"")) {
            partial = 1;
        }
        if (strstr(line.data, "\"type\":\"commit\"")) commit = 1;
        if (strstr(line.data, "\"type\":\"final\"")) {
            CHECK(strstr(line.data, "\"stable_text\":\"") && !strstr(line.data, "\"stable_text\":\"\""));
            final_seen = 1;
        }
        CHECK(fwrite(line.data, 1, line.len, stdout) == line.len);
    }
    CHECK(status == expected);
}

int main(int argc, char **argv) {
    if (argc != 4) {
        fprintf(stderr, "usage: asr ABSOLUTE_MODEL_DIR LANGUAGE SYNTHETIC_MONO_16K_S16LE.pcm\n");
        return EXIT_FAILURE;
    }
    const char *dir = argv[1], *language = argv[2];
    speech_asr_v1 *stream = NULL;
    speech_asr_v1_jsonl line;
    float pcm[997] = {0};
    uint32_t version = speech_asr_v1_version();
    CHECK(version == SPEECH_ASR_V1_VERSION);
    CHECK(speech_asr_v1_create(0, dir, strlen(dir), language, strlen(language), 1, &stream)
          == SPEECH_ASR_V1_VERSION_MISMATCH && !stream);
    OK(speech_asr_v1_create(version, dir, strlen(dir), language, strlen(language), 1, &stream));
    OK(speech_asr_v1_push_f32(stream, pcm, 639));
    OK(speech_asr_v1_cancel(stream));
    OK(speech_asr_v1_cancel(stream));
    OK(speech_asr_v1_next_jsonl(stream, &line));
    CHECK(strstr(line.data, "\"type\":\"cancelled\""));
    CHECK(speech_asr_v1_next_jsonl(stream, &line) == SPEECH_ASR_V1_DONE);
    CHECK(speech_asr_v1_push_f32(stream, pcm, 1) == SPEECH_ASR_V1_INVALID_STATE);
    OK(speech_asr_v1_release(&stream));
    CHECK(!stream);

    FILE *audio;
#ifdef _MSC_VER
    CHECK(fopen_s(&audio, argv[3], "rb") == 0);
#else
    audio = fopen(argv[3], "rb");
    CHECK(audio);
#endif
    OK(speech_asr_v1_create(version, dir, strlen(dir), language, strlen(language), 1, &stream));
    CHECK(speech_asr_v1_next_jsonl(stream, &line) == SPEECH_ASR_V1_EMPTY);
    pcm[0] = NAN;
    CHECK(speech_asr_v1_push_f32(stream, pcm, 1) == SPEECH_ASR_V1_INVALID_ARGUMENT);
    uint8_t bytes[2 * 997];
    size_t n;
    while ((n = fread(bytes, 1, sizeof(bytes), audio)) != 0) {
        CHECK(n % 2 == 0);
        for (size_t i = 0; i < n / 2; ++i) {
            int value = bytes[2 * i] + 256 * bytes[2 * i + 1];
            pcm[i] = (float)(value >= 32768 ? value - 65536 : value) / 32768.0f;
        }
        OK(speech_asr_v1_push_f32(stream, pcm, n / 2));
        samples += n / 2;
        drain(stream, SPEECH_ASR_V1_EMPTY);
    }
    CHECK(!ferror(audio) && fclose(audio) == 0);
    OK(speech_asr_v1_finish(stream));
    OK(speech_asr_v1_finish(stream));
    drain(stream, SPEECH_ASR_V1_DONE);
    CHECK(partial && commit && final_seen);
    OK(speech_asr_v1_release(&stream));
    OK(speech_asr_v1_release(&stream));
    return EXIT_SUCCESS;
}
