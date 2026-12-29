#ifndef SPEECH_SCHEDULER_H
#define SPEECH_SCHEDULER_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Experimental synchronous control API. Run on a worker, off the audio thread.
 * Each driver serializes one model's operations. IDs belong to that driver.
 * Use disjoint, aligned storage for all handles and outputs. Outputs are values
 * owned by the caller and written only on OK. On PANIC stop and destroy. */
#define SPEECH_SCHED_V1_VERSION 1u
typedef struct speech_scheduler_v1 speech_scheduler_v1;
typedef struct speech_ticket_v1 speech_ticket_v1;
typedef int32_t speech_sched_v1_status;
enum {
    SPEECH_SCHED_V1_OK = 0,
    SPEECH_SCHED_V1_VERSION_MISMATCH = 1,
    SPEECH_SCHED_V1_INVALID_ARGUMENT = 2,
    SPEECH_SCHED_V1_PANIC = 13,
    SPEECH_SCHED_V1_EMPTY = 14,
    SPEECH_SCHED_V1_DONE = 15,
    SPEECH_SCHED_V1_INVALID_CAPACITY = 16,
    SPEECH_SCHED_V1_ID_EXHAUSTED = 17,
    SPEECH_SCHED_V1_BUSY = 18,
    SPEECH_SCHED_V1_IN_USE = 19,
    SPEECH_SCHED_V1_STALE = 20,
    SPEECH_SCHED_V1_INVALID_STATE = 21,
    SPEECH_SCHED_V1_INVALID_RANGE = 22,
    SPEECH_SCHED_V1_BACKPRESSURE = 23,
    SPEECH_SCHED_V1_SCHEDULER_CLOSED = 24
};

enum {
    SPEECH_SCHED_V1_QUEUE = 1,
    SPEECH_SCHED_V1_REJECT = 2,
    SPEECH_SCHED_V1_REPLACE = 3
};

typedef struct speech_request_v1 {
    uint64_t session;
    uint64_t generation;
} speech_request_v1;

typedef struct speech_receipt_v1 {
    speech_request_v1 request;
    uint64_t segment;
    uint64_t first_frame; /* Generation-relative, across all channels. */
    uint32_t frames;
} speech_receipt_v1;

enum {
    SPEECH_SCHED_V1_QUEUED = 1,
    SPEECH_SCHED_V1_STARTED = 2,
    SPEECH_SCHED_V1_INVALIDATED = 3,
    SPEECH_SCHED_V1_CUTOFF_REQUIRED = 4,
    SPEECH_SCHED_V1_CANCELLED = 5,
    SPEECH_SCHED_V1_OUTPUT_FAULT = 6,
    SPEECH_SCHED_V1_RELEASED = 7,
    SPEECH_SCHED_V1_TOKEN_ACCEPTED = 8,
    SPEECH_SCHED_V1_PCM_QUEUED = 9,
    SPEECH_SCHED_V1_RENDERED = 10,
    SPEECH_SCHED_V1_DUPLICATE_RECEIPT = 11
};

typedef struct speech_event_v1 {
    uint32_t kind;
    /* All events carry receipt.request. Only PCM_QUEUED, RENDERED and
     * DUPLICATE_RECEIPT carry a range. Other range fields are zero. */
    speech_receipt_v1 receipt;
} speech_event_v1;

typedef struct speech_ticket_state_v1 {
    speech_request_v1 request;
    uint32_t cancelled; /* Invalidation flag, independent of output confirmation. */
    uint32_t released;  /* Engine call and callbacks have returned, or never ran. */
} speech_ticket_state_v1;

uint32_t speech_scheduler_v1_version(void);
/* Create and submit each require a NULL-initialized slot. On OK the caller
 * owns the new handle. running and per-request pending_blocks must be positive. */
speech_sched_v1_status speech_scheduler_v1_create(uint32_t version, uint32_t running,
                                                  uint32_t waiting, uint32_t pending_blocks,
                                                  speech_scheduler_v1 **slot);
/* BUSY refuses admission without changing prior jobs. REPLACE affects only
 * this session. Dispatch engine work on STARTED, including after release. */
speech_sched_v1_status speech_scheduler_v1_submit(speech_scheduler_v1 *driver, uint64_t session,
                                                  uint32_t policy, speech_ticket_v1 **ticket);
/* Drain each command's ordered batch until EMPTY before the next command.
 * An unread event causes BACKPRESSURE without consuming the command. After
 * finish, next_event returns DONE. waiting counts queued requests. */
speech_sched_v1_status speech_scheduler_v1_next_event(speech_scheduler_v1 *driver, speech_event_v1 *out);
speech_sched_v1_status speech_scheduler_v1_waiting(speech_scheduler_v1 *driver, uint32_t *out);
speech_sched_v1_status speech_scheduler_v1_accept_token(speech_scheduler_v1 *driver, speech_request_v1 id);
/* Reserve host PCM storage first. Tag it with the PCM_QUEUED receipt. A full
 * receipt queue returns BACKPRESSURE. Report only contiguous rendered frames,
 * including partial blocks. DUPLICATE_RECEIPT advances nothing. */
speech_sched_v1_status speech_scheduler_v1_queue_pcm(speech_scheduler_v1 *driver, speech_request_v1 id,
                                                     uint64_t segment, uint32_t frames);
speech_sched_v1_status speech_scheduler_v1_report_render(speech_scheduler_v1 *driver, speech_receipt_v1 receipt);
/* Cancel invalidates immediately. On CUTOFF_REQUIRED discard pending PCM
 * and prevent future delivery before confirming success (1). Failure (0)
 * emits OUTPUT_FAULT. Repeat cancel/confirmation calls are idempotent. */
speech_sched_v1_status speech_scheduler_v1_cancel(speech_scheduler_v1 *driver, speech_request_v1 id);
speech_sched_v1_status speech_scheduler_v1_confirm_cutoff(speech_scheduler_v1 *driver, speech_request_v1 id,
                                                          uint32_t success);
/* Signal engine return only after all callbacks have exited. finish returns
 * IN_USE while jobs or receipts remain, and closes the stream on OK. */
speech_sched_v1_status speech_scheduler_v1_release(speech_scheduler_v1 *driver, speech_request_v1 id);
speech_sched_v1_status speech_scheduler_v1_finish(speech_scheduler_v1 *driver);

/* Ticket reads may overlap driver calls. Poll flags independently. Only wait
 * from a separate thread that allows the driver to make progress. */
speech_sched_v1_status speech_ticket_v1_poll(const speech_ticket_v1 *ticket, speech_ticket_state_v1 *out);
#if !defined(__wasm__)
speech_sched_v1_status speech_ticket_v1_wait_released(const speech_ticket_v1 *ticket);
#endif
/* Stop each handle's users before destroying it. Each destroy clears its slot
 * and accepts a NULL handle. Never use aliases afterwards. Tickets may outlive
 * the driver. Destroy before finish abandons running jobs (SCHEDULER_CLOSED
 * for their ticket readers), invalidates outstanding work and discards events.
 * Destroying a ticket alone neither cancels nor releases a running job. */
speech_sched_v1_status speech_ticket_v1_destroy(speech_ticket_v1 **slot);
speech_sched_v1_status speech_scheduler_v1_destroy(speech_scheduler_v1 **slot);

#ifdef __cplusplus
}
#endif
#endif
