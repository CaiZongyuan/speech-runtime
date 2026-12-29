/* A synthetic ABI peer for the Rust loader. No engine, runtime data or weights. */
#include <assert.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#define EXPORT __declspec(dllexport)
#else
#define EXPORT __attribute__((visibility("default")))
#endif

typedef struct {
    int threads;
    const char *data;
    int compute;
    int telemetry;
    int reserved[4];
} Options;

typedef int (*Audio)(const float *, size_t, void *);
typedef void (*Word)(int, const char *, double, double, void *);

static int bad_version, model, voice, audio, strings, stops, truncated;

EXPORT void mock_wrong_version(int value) { bad_version = value; }
EXPORT int mock_live(void) { return model + voice + audio + strings; }
EXPORT int mock_stops(void) { return stops; }
EXPORT const char *neutts_version(void) { return bad_version ? "0" : "2.0.1"; }

EXPORT Options neutts_options_default(void) {
    Options options = {0, NULL, 2, 1, {0}};
    return options;
}

EXPORT int neutts_model_open(const char *backbone, const char *decoder, const Options *options, void **out) {
    assert(!mock_live() && options->threads == 3 && !options->telemetry);
    assert(options->compute == 2 && !strcmp(options->data, "data"));
    assert(!strcmp(backbone, "backbone") && !strcmp(decoder, "decoder"));
    model = 1;
    *out = &model;
    return 0;
}

EXPORT void neutts_model_close(void *m) {
    assert(m == &model && model && !voice && !audio && !strings);
    model = 0;
}

EXPORT int neutts_supports_language(const void *m, const char *lang) {
    assert(m == &model && model);
    return !strcmp(lang, "en") || !strcmp(lang, "zh");
}

EXPORT int neutts_voice_open_ex(void *m, const char *file, const char *transcript,
                                const char *lang, void **out, uint32_t *warnings) {
    assert(m == &model && model && !voice);
    assert(!strcmp(lang, "en") && !strcmp(file, "voice"));
    if (!strcmp(transcript, "fail")) return 4;
    *warnings = !strcmp(transcript, "mismatch") ? 16 : 0;
    voice = 1;
    *out = &voice;
    return 0;
}

EXPORT void neutts_voice_close(void *v) {
    assert(v == &voice && model && voice && !audio);
    voice = 0;
}

EXPORT int neutts_normalise(const void *m, const char *text, const char *lang, char **out) {
    if (!neutts_supports_language(m, lang)) return 5;
    *out = malloc(2);
    assert(*out && !strings);
    (*out)[0] = !strcmp(text, "invalid") ? '\xff' : 'x';
    (*out)[1] = 0;
    strings++;
    return 0;
}

EXPORT void neutts_string_free(char *s) {
    assert(strings == 1);
    strings--;
    free(s);
}

EXPORT int neutts_synthesize_stream_words(void *m, const void *v, const char *text, const char *lang,
                                         uint64_t seed, Audio pcm, Word word, void *user, void **out) {
    assert(model && voice && !audio && m == &model && v == &voice && seed == UINT64_MAX);
    if (!neutts_supports_language(m, lang)) return 5;
    if (!strcmp(text, "missing")) return 0;
    audio = 1;
    *out = &audio;
    truncated = !strcmp(text, "short");
    char name[] = "first";
    float samples[] = {0.25f, -0.25f};
    if (!strcmp(text, "bad-pcm")) samples[0] = 2.0f;
    if (!strcmp(text, "bad-word")) name[0] = '\xff';
    word(0, name, !strcmp(text, "bad-time") ? -1.0 : -5.55e-17, 0.0001, user);
    name[0] = 'X';
    if (!pcm(samples, 2, user)) {
        stops++;
        /* Deliberately attempt stale output inside the call. */
        word(1, "late", 0.0, 0.1, user);
        assert(!pcm(samples, 2, user));
        return 0;
    }
    samples[0] = 0.5f;
    pcm(samples, 1, user);
    return 0;
}

EXPORT int neutts_audio_cut_short(const void *a) {
    assert(a == &audio && audio);
    return truncated;
}

EXPORT void neutts_audio_free(void *a) {
    assert(a == &audio && audio && model && voice);
    audio = 0;
}
