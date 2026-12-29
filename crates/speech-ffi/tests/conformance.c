/* Run from the workspace root. Compare every field of the frozen v1 JSONL
 * records in order, without pulling a JSON parser into this C11 consumer. */
#include "speech_scheduler.h"
#include <inttypes.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CHECK(test) do { if (!(test)) { \
    fprintf(stderr, "line %d: %s failed\n", __LINE__, #test); exit(EXIT_FAILURE); \
} } while (0)
#define OK(call) CHECK((call) == SPEECH_SCHED_V1_OK)

static speech_scheduler_v1 *driver;
static FILE *fixture;
static char row[1024];
static unsigned sequence;
static unsigned rendered, stale, duplicates, cancellations, peak_waiting;

static void append(const char *format, ...) {
    size_t used = strlen(row);
    va_list args;
    va_start(args, format);
    int count = vsnprintf(row + used, sizeof(row) - used, format, args);
    va_end(args);
    CHECK(count >= 0 && (size_t)count < sizeof(row) - used);
}

static void begin(unsigned source_ms, unsigned available_ms, const char *op) {
    row[0] = 0;
    append("{\"schema\":\"speech.scheduler.v1\",\"sequence\":%u,\"source_ns\":%u,"
           "\"available_ns\":%u,\"input\":{\"op\":\"%s\"", ++sequence,
           source_ms * 1000000, available_ms * 1000000, op);
}

static void request(speech_request_v1 id) {
    append("{\"session\":%" PRIu64 ",\"generation\":%" PRIu64 "}", id.session, id.generation);
}

static void receipt(speech_receipt_v1 range) {
    append("{\"request\":");
    request(range.request);
    append(",\"segment\":%" PRIu64 ",\"first_frame\":%" PRIu64 ",\"frames\":%" PRIu32 "}",
           range.segment, range.first_frame, range.frames);
}

static void record(speech_sched_v1_status result, speech_receipt_v1 *queued) {
    static const char *const names[] = {
        NULL, "queued", "started", "invalidated", "cutoff_required", "cancelled",
        "output_fault", "released", "token_accepted", "pcm_queued", "rendered", "duplicate_receipt"
    };
    speech_event_v1 event;
    speech_sched_v1_status status;
    uint32_t waiting;
    int first = 1;
    append("},\"result\":{");
    if (result == SPEECH_SCHED_V1_STALE) {
        ++stale;
        append("\"Err\":\"stale\"");
    } else {
        OK(result);
        append("\"Ok\":[");
    }
    while ((status = speech_scheduler_v1_next_event(driver, &event)) == SPEECH_SCHED_V1_OK) {
        OK(result);
        CHECK(event.kind > 0 && event.kind < sizeof(names) / sizeof(names[0]));
        append("%s{\"kind\":\"%s\",\"data\":", first ? "" : ",", names[event.kind]);
        first = 0;
        if (event.kind == SPEECH_SCHED_V1_PCM_QUEUED) {
            CHECK(queued != NULL);
            *queued = event.receipt;
            queued = NULL;
            receipt(event.receipt);
        } else if (event.kind == SPEECH_SCHED_V1_RENDERED) {
            rendered += event.receipt.frames;
            receipt(event.receipt);
        } else if (event.kind == SPEECH_SCHED_V1_DUPLICATE_RECEIPT) {
            ++duplicates;
            receipt(event.receipt);
        } else {
            cancellations += event.kind == SPEECH_SCHED_V1_CANCELLED;
            request(event.receipt.request);
        }
        append("}");
    }
    CHECK(queued == NULL);
    CHECK(status == (sequence == 16 ? SPEECH_SCHED_V1_DONE : SPEECH_SCHED_V1_EMPTY));
    OK(speech_scheduler_v1_waiting(driver, &waiting));
    if (waiting > peak_waiting) peak_waiting = waiting;
    append("%s},\"waiting\":%" PRIu32 "}", result == SPEECH_SCHED_V1_OK ? "]" : "", waiting);
    char expected[sizeof(row)];
    CHECK(fgets(expected, sizeof(expected), fixture) != NULL);
    expected[strcspn(expected, "\r\n")] = 0;
    if (strcmp(expected, row) != 0) {
        fprintf(stderr, "expected %s\nobserved %s\n", expected, row);
        exit(EXIT_FAILURE);
    }
}

static speech_ticket_state_v1 poll_ticket(speech_ticket_v1 *ticket) {
    speech_ticket_state_v1 state;
    OK(speech_ticket_v1_poll(ticket, &state));
    return state;
}

static speech_request_v1 submit(unsigned ms, speech_ticket_v1 **ticket) {
    begin(ms, ms, "submit");
    append(",\"session\":1,\"policy\":\"queue\"");
    record(speech_scheduler_v1_submit(driver, 1, SPEECH_SCHED_V1_QUEUE, ticket), NULL);
    return poll_ticket(*ticket).request;
}

static void command(unsigned source, unsigned available, const char *op, speech_request_v1 id) {
    begin(source, available, op);
    append(",\"request\":");
    request(id);
}

typedef struct {
    speech_receipt_v1 range;
    float samples[240]; /* 10 ms at 24 kHz, mono. The sink owns the storage. */
} block;

static void pcm(unsigned source, unsigned available, speech_request_v1 id, block *slot) {
    command(source, available, "pcm", id);
    append(",\"segment\":1,\"frames\":240");
    record(speech_scheduler_v1_queue_pcm(driver, id, 1, 240), slot ? &slot->range : NULL);
}

static void render(unsigned source, unsigned available, block *slot) {
    begin(source, available, "render");
    append(",\"receipt\":");
    receipt(slot->range);
    record(speech_scheduler_v1_report_render(driver, slot->range), NULL);
}

static void conformance(void) {
    speech_ticket_v1 *a = NULL, *b = NULL;
    block sink[2] = {0};
    OK(speech_scheduler_v1_create(SPEECH_SCHED_V1_VERSION, 1, 1, 2, &driver));
    speech_request_v1 x = submit(0, &a);
    pcm(0, 1, x, &sink[0]);
    pcm(1, 2, x, &sink[1]);
    render(10, 10, &sink[0]);
    for (int i = 0; i < 2; ++i) {
        command(11, 11, "cancel", x);
        record(speech_scheduler_v1_cancel(driver, x), NULL);
    }
    CHECK(poll_ticket(a).cancelled);
    CHECK(sink[1].range.first_frame == 240);
    memset(&sink[1], 0, sizeof(sink[1])); /* Discard once before acknowledging. */
    command(12, 12, "cutoff", x);
    append(",\"success\":true");
    record(speech_scheduler_v1_confirm_cutoff(driver, x, 1), NULL);
    CHECK(!poll_ticket(a).released);
    speech_request_v1 y = submit(13, &b);
    command(9, 14, "token", x);
    record(speech_scheduler_v1_accept_token(driver, x), NULL);
    pcm(10, 14, x, NULL);
    command(15, 15, "release", x);
    record(speech_scheduler_v1_release(driver, x), NULL);
    CHECK(poll_ticket(a).released);
    OK(speech_ticket_v1_wait_released(a));
    pcm(16, 16, y, &sink[0]);
    render(26, 26, &sink[0]);
    render(26, 27, &sink[0]);
    command(28, 28, "release", y);
    record(speech_scheduler_v1_release(driver, y), NULL);
    begin(29, 29, "end");
    record(speech_scheduler_v1_finish(driver), NULL);
    CHECK(fgetc(fixture) == EOF && !ferror(fixture));
    CHECK(speech_scheduler_v1_cancel(driver, y) == SPEECH_SCHED_V1_INVALID_STATE);
    OK(speech_scheduler_v1_destroy(&driver));
    OK(speech_ticket_v1_wait_released(b));
    OK(speech_ticket_v1_destroy(&a));
    OK(speech_ticket_v1_destroy(&b));
    CHECK(!a && !b && !driver);
}

static speech_receipt_v1 expect_event(uint32_t kind, speech_request_v1 id) {
    speech_event_v1 event;
    OK(speech_scheduler_v1_next_event(driver, &event));
    CHECK(event.kind == kind);
    CHECK(event.receipt.request.session == id.session);
    CHECK(event.receipt.request.generation == id.generation);
    return event.receipt;
}

static void lifecycle(void) {
    speech_ticket_v1 *a = NULL, *b = NULL, *c = NULL;
    speech_event_v1 event;
    CHECK(speech_scheduler_v1_version() == SPEECH_SCHED_V1_VERSION);
    CHECK(speech_scheduler_v1_create(0, 1, 1, 1, &driver) == SPEECH_SCHED_V1_VERSION_MISMATCH);
    CHECK(speech_scheduler_v1_create(1, 0, 1, 1, &driver) == SPEECH_SCHED_V1_INVALID_CAPACITY);
    CHECK(speech_scheduler_v1_create(1, 1, 1, 1, NULL) == SPEECH_SCHED_V1_INVALID_ARGUMENT);
    OK(speech_scheduler_v1_create(1, 1, 1, 1, &driver));
    CHECK(speech_scheduler_v1_next_event(driver, &event) == SPEECH_SCHED_V1_EMPTY);
    CHECK(speech_scheduler_v1_submit(driver, 1, 99, &a) == SPEECH_SCHED_V1_INVALID_ARGUMENT);
    CHECK(speech_scheduler_v1_submit(driver, 1, SPEECH_SCHED_V1_QUEUE, NULL) == SPEECH_SCHED_V1_INVALID_ARGUMENT);
    OK(speech_scheduler_v1_submit(driver, 1, SPEECH_SCHED_V1_QUEUE, &a));
    speech_request_v1 x = poll_ticket(a).request;
    CHECK(speech_scheduler_v1_next_event(driver, NULL) == SPEECH_SCHED_V1_INVALID_ARGUMENT);
    CHECK(speech_scheduler_v1_cancel(driver, x) == SPEECH_SCHED_V1_BACKPRESSURE);
    expect_event(SPEECH_SCHED_V1_STARTED, x);
    CHECK(speech_scheduler_v1_finish(driver) == SPEECH_SCHED_V1_IN_USE);
    CHECK(speech_scheduler_v1_submit(driver, 2, SPEECH_SCHED_V1_QUEUE, &a) == SPEECH_SCHED_V1_INVALID_ARGUMENT);
    CHECK(speech_scheduler_v1_submit(driver, 2, SPEECH_SCHED_V1_REJECT, &b) == SPEECH_SCHED_V1_BUSY);
    OK(speech_scheduler_v1_submit(driver, 2, SPEECH_SCHED_V1_QUEUE, &b));
    speech_request_v1 y = poll_ticket(b).request;
    expect_event(SPEECH_SCHED_V1_QUEUED, y);
    CHECK(speech_scheduler_v1_submit(driver, 2, SPEECH_SCHED_V1_QUEUE, &c) == SPEECH_SCHED_V1_BUSY);
    CHECK(speech_scheduler_v1_submit(driver, 1, SPEECH_SCHED_V1_REPLACE, &c) == SPEECH_SCHED_V1_BUSY);
    CHECK(!c && !poll_ticket(a).cancelled && !poll_ticket(b).cancelled);
    OK(speech_scheduler_v1_submit(driver, 2, SPEECH_SCHED_V1_REPLACE, &c));
    speech_request_v1 z = poll_ticket(c).request;
    expect_event(SPEECH_SCHED_V1_INVALIDATED, y);
    expect_event(SPEECH_SCHED_V1_CANCELLED, y);
    expect_event(SPEECH_SCHED_V1_RELEASED, y);
    expect_event(SPEECH_SCHED_V1_QUEUED, z);
    CHECK(poll_ticket(b).cancelled && poll_ticket(b).released && !poll_ticket(a).cancelled);
    CHECK(speech_scheduler_v1_accept_token(driver, z) == SPEECH_SCHED_V1_INVALID_STATE);
    OK(speech_scheduler_v1_accept_token(driver, x));
    expect_event(SPEECH_SCHED_V1_TOKEN_ACCEPTED, x);
    OK(speech_scheduler_v1_queue_pcm(driver, x, 4, 100));
    speech_receipt_v1 r = expect_event(SPEECH_SCHED_V1_PCM_QUEUED, x);
    CHECK(speech_scheduler_v1_queue_pcm(driver, x, 5, 1) == SPEECH_SCHED_V1_BACKPRESSURE);
    r.segment = 5;
    CHECK(speech_scheduler_v1_report_render(driver, r) == SPEECH_SCHED_V1_INVALID_RANGE);
    r.segment = 4;
    r.frames = 50;
    OK(speech_scheduler_v1_report_render(driver, r));
    CHECK(expect_event(SPEECH_SCHED_V1_RENDERED, x).frames == 50);
    OK(speech_scheduler_v1_cancel(driver, x));
    expect_event(SPEECH_SCHED_V1_INVALIDATED, x);
    expect_event(SPEECH_SCHED_V1_CUTOFF_REQUIRED, x);
    OK(speech_scheduler_v1_release(driver, x));
    expect_event(SPEECH_SCHED_V1_RELEASED, x);
    expect_event(SPEECH_SCHED_V1_STARTED, z);
    CHECK(poll_ticket(a).released);
    CHECK(speech_scheduler_v1_confirm_cutoff(driver, x, 2) == SPEECH_SCHED_V1_INVALID_ARGUMENT);
    OK(speech_scheduler_v1_confirm_cutoff(driver, x, 0));
    expect_event(SPEECH_SCHED_V1_OUTPUT_FAULT, x);
    OK(speech_scheduler_v1_confirm_cutoff(driver, x, 1));
    CHECK(speech_scheduler_v1_next_event(driver, &event) == SPEECH_SCHED_V1_EMPTY);
    OK(speech_scheduler_v1_destroy(&driver));
    CHECK(speech_ticket_v1_wait_released(c) == SPEECH_SCHED_V1_SCHEDULER_CLOSED);
    OK(speech_ticket_v1_destroy(&a));
    OK(speech_ticket_v1_destroy(&b));
    OK(speech_ticket_v1_destroy(&c));
    OK(speech_ticket_v1_destroy(&c));
    OK(speech_scheduler_v1_destroy(&driver));
}

int main(int argc, char **argv) {
    CHECK(argc == 2);
#ifdef _MSC_VER
    CHECK(fopen_s(&fixture, argv[1], "r") == 0);
#else
    fixture = fopen(argv[1], "r");
    CHECK(fixture != NULL);
#endif
    conformance();
    CHECK(fclose(fixture) == 0);
    lifecycle();
    printf("{\"steps\":%u,\"rendered_frames\":%u,\"duplicate_receipts\":%u,"
           "\"stale_rejections\":%u,\"cancellations\":%u,\"peak_waiting\":%u}\n",
           sequence, rendered, duplicates, stale, cancellations, peak_waiting);
    return EXIT_SUCCESS;
}
