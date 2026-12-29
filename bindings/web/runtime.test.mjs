import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import { openRuntime, openTinyAsr } from "./node.mjs";
import { applyEvents } from "./tinyasr.mjs";
import { verify } from "./tinyasr-assets.mjs";

test("borrowed interleaved PCM, clock barriers and whole-block retries", async () => {
  const host = await openRuntime();
  const block = {
    clock: 1n, firstFrame: 100n, timestampNs: 9_007_199_254_740_993n,
    samples: new Int16Array([-1, 2, -3, 4]), channels: 2, sampleRate: 48000,
  };
  assert.equal(host.accept(block), 2);
  block.samples.fill(0);
  assert.throws(() => host.accept(block), /OverlappingFrames/);
  const next = { ...block, firstFrame: 102n, timestampNs: block.timestampNs + 1n };
  assert.throws(() => host.accept({ ...next, samples: new Float32Array(2) }), /FormatChanged/);
  assert.throws(() => host.accept({ ...next, firstFrame: 104n }), /MissingDiscontinuity/);
  assert.equal(host.stream().nextFrame, 102n);
  assert.equal(host.accept(next), 2);

  assert.equal(host.suspend("route_changed").state, "Suspended(RouteChanged)");
  assert.throws(() => host.accept(block), /InvalidState/);
  assert.throws(() => host.resume(1), /WrongClock/);
  const clock = 2n ** 63n;
  assert.deepEqual(host.resume(clock), { clock, state: "Active", nextFrame: null });
  assert.throws(() => host.accept(block), /WrongClock/);
  const fresh = {
    clock, firstFrame: 0n, timestampNs: next.timestampNs + 1n,
    samples: new Float32Array(160), channels: 1, sampleRate: 16000,
  };
  assert.throws(() => host.accept(fresh), /MissingDiscontinuity/);
  fresh.discontinuity = true;
  assert.throws(() => host.accept({ ...fresh, timestampNs: next.timestampNs }), /NonMonotonicTimestamp/);
  assert.equal(host.accept(fresh), 160);
  host.fault("device_lost");
  assert.throws(() => host.resume(clock + 1n), /Faulted/);
  assert.equal(host.reset().state, "Stopped");
  assert.equal(host.resume(clock + 1n).state, "Active");
  host.close();
  assert.throws(() => host.stream(), /Closed/);
});

test("invalid input and transfer limits leave the first block retryable", async () => {
  const host = await openRuntime();
  const frame = {
    clock: 1, firstFrame: 0, timestampNs: 0, samples: new Float32Array(2), channels: 2, sampleRate: 44100,
  };
  assert.throws(() => host.accept({ ...frame, channels: 65537 }), /InvalidArgument/);
  assert.throws(() => host.accept({ ...frame, samples: new Float32Array(3) }), /IncompleteFrame/);
  assert.throws(() => host.accept({ ...frame, samples: new Int16Array() }), /Empty/);
  assert.throws(() => host.accept({ ...frame, samples: new Uint8Array(8) }), TypeError);
  assert.throws(() => host.accept({ ...frame, samples: new Float32Array(32769) }), /TransferLimit/);
  assert.throws(() => host.accept({ ...frame, clock: 2 ** 53 }), RangeError);
  assert.throws(() => host.accept({ ...frame, timestampNs: 2n ** 64n - 1n }), /TimestampOverflow/);
  assert.throws(() => host.accept({ ...frame, firstFrame: -1 }), /InvalidPosition/);
  assert.equal(host.accept(frame), 1);
  assert.equal((await openRuntime()).stream().nextFrame, null);
});

test("explicit caller revisions, UTF-8 limits and detached submissions", async () => {
  const host = await openRuntime({ session: 3, maxBytes: 8 });
  assert.deepEqual(host.apply(3, 1, { partial: "你好" }), { revision: 1, stable: "", provisional: "你好" });
  assert.throws(() => host.apply(4, 2, { replace: "" }), /WrongSession/);
  assert.throws(() => host.apply(3, 3, { replace: "" }), /OutOfOrder/);
  assert.throws(() => host.apply(3, 2, { partial: "你好吗" }), /TextLimit/);
  assert.deepEqual(host.apply(3, 2, { commit: { append: "你", provisional: "好" } }), {
    revision: 2, stable: "你", provisional: "好",
  });
  const snapshot = host.submitTranscript();
  assert.equal(host.apply(3, 3, { replace: "Hello" }).stable, "Hello");
  assert.ok(Object.isFrozen(snapshot));
  assert.deepEqual(snapshot, { session: 3, sourceRevision: 2, text: "你好" });
});

test("the actual WASM scheduler matches every CLI fixture result and queue depth", async () => {
  const host = await openRuntime();
  const fixture = new URL("../../benchmarks/fixtures/cancellation-v1.jsonl", import.meta.url);
  const rows = (await readFile(fixture, "utf8")).trim().split("\n");
  assert.equal(rows.length, 16);
  for (const line of rows) {
    const expected = JSON.parse(line);
    const actual = host.schedule(expected.input);
    assert.deepEqual(actual.result, expected.result, `sequence ${expected.sequence}`);
    assert.equal(actual.waiting, expected.waiting);
    if (expected.input.op === "end") assert.equal(actual.idle, true);
  }
});

test("bounded scheduler, independent release and failed output confirmation", async () => {
  const host = await openRuntime({ pendingBlocks: 1 });
  const submit = { op: "submit", session: 1, policy: "reject" };
  const request = host.schedule(submit).result.Ok[0].data;
  assert.equal(host.schedule(submit).result.Err, "busy");
  const pcm = { op: "pcm", request, segment: 1, frames: 240 };
  assert.equal(host.schedule(pcm).result.Ok[0].kind, "pcm_queued");
  assert.equal(host.schedule(pcm).result.Err, "backpressure");
  host.schedule({ op: "cancel", request });
  assert.equal(host.schedule({ op: "release", request }).idle, false);
  assert.equal(host.schedule({ op: "end" }).result.Err, "invalid_state");
  const ack = host.schedule({ op: "cutoff", request, success: false });
  assert.equal(ack.result.Ok[0].kind, "output_fault");
  assert.equal(ack.idle, true);
});

test("TinyASR rejects unsupported languages and invalid assets before starting a Worker", async () => {
  await assert.rejects(openTinyAsr({ language: "auto" }), RangeError);
  await assert.rejects(verify("tinyasr.wasm", new Uint8Array(0)), /size/);
  await assert.rejects(verify("worker.js", new Uint8Array(7396)), /SHA-256/);
});

test("scripted TinyASR events keep word joins, provisional suffixes and explicit replacements", async () => {
  const host = await openRuntime();
  const initial = { revision: 0, stable: "", provisional: "" };
  const partial = applyEvents(host, 1, initial, [
    { type: "commit", words: [{ text: "语" }, { text: "音", join: true }] },
    { type: "partial", open: [{ text: "Rust" }], tail: [{ text: "SDK" }] },
    { type: "eou", at: 1, p: 0.9 },
  ]);
  assert.deepEqual(partial, { revision: 2, stable: "语音", provisional: " Rust SDK" });
  const committed = applyEvents(host, 1, partial, [{ type: "commit", words: [{ text: "SDK" }] }]);
  assert.deepEqual(committed, { revision: 3, stable: "语音 SDK", provisional: "" });
  const snapshot = host.submitTranscript();
  const replaced = applyEvents(host, 1, committed, [{ type: "replace", words: [{ text: "Speech" }] }]);
  assert.equal(replaced.stable, "Speech");
  assert.equal(snapshot.text, "语音 SDK");
  host.close();
});
