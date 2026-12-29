import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import { createMicrophone } from "./browser.mjs";

// Run the actual processor and Worker handlers in Node with synthetic quanta,
// structured-clone transfers and a local response containing the release WASM.
test("bounded worklet transfers, sample time, marked loss and ordered WASM accept", async () => {
  let Processor;
  const sent = [];
  globalThis.registerProcessor = (name, ctor) => { Processor = ctor; };
  globalThis.AudioWorkletProcessor = class {
    port = { postMessage: (block, transfer) => sent.push(structuredClone(block, { transfer })) };
  };
  await import("./capture-worklet.mjs");
  const processor = new Processor();
  const capture = frame => {
    globalThis.currentFrame = frame;
    processor.process([[new Float32Array(128).fill(0.25)]]);
  };
  for (let i = 0; i < 9; i++) capture(i * 128);
  assert.equal(sent.length, 8);
  assert.equal(sent[0].samples[127], 0.25);

  const replies = [];
  const artifact = new URL("../../target/wasm32-unknown-unknown/release/speech_wasm.wasm", import.meta.url);
  globalThis.fetch = async url => {
    assert.ok(url.pathname.endsWith("/build/speech_wasm.wasm"));
    return new Response(await readFile(artifact));
  };
  globalThis.self = {
    postMessage: (message, transfer) => replies.push(structuredClone(message, { transfer })),
  };
  await import("./capture-worker.mjs");
  await self.onmessage({ data: { clock: 8n } });
  assert.deepEqual(replies.shift(), { ready: true });
  const push = block => {
    self.onmessage({ data: { block, sampleRate: 48000, originNs: 123n } });
    return replies.shift();
  };
  for (let i = 0; i < 8; i++) {
    const { block, info } = push(sent.shift());
    assert.equal(info.clock, 8n);
    assert.equal(info.timestampNs, 123n + BigInt(128 * i) * 1_000_000_000n / 48000n);
    assert.equal(info.accepted, 128);
    assert.equal(info.discontinuity, i === 0);
    processor.port.onmessage({ data: block });
  }
  capture(9 * 128);
  const { info, block } = push(sent.shift());
  assert.equal(info.dropped, 128);
  assert.equal(info.discontinuity, true);
  assert.equal(push(block).error, "OverlappingFrames");
});

test("opt-in capture, stop during permission, late callbacks, route break and cleanup", async () => {
  const media = new EventTarget();
  const asks = [];
  media.getUserMedia = () => {
    const pending = Promise.withResolvers();
    asks.push(pending);
    return pending.promise;
  };
  Object.defineProperty(navigator, "mediaDevices", { value: media });
  globalThis.isSecureContext = true;
  globalThis.window = new EventTarget();
  globalThis.document = new EventTarget();
  globalThis.AudioContext = class extends EventTarget {
    audioWorklet = { addModule() {} };
    sampleRate = 48000;
    currentTime = 0;
    resume() { this.state = "running"; }
    close() { this.state = "closed"; }
    createMediaStreamSource() { return { connect() {}, disconnect() {} }; }
  };
  let node, worker;
  globalThis.AudioWorkletNode = class {
    constructor() { node = this; }
    port = { close() {}, postMessage() {} };
    connect() {}
    disconnect() {}
  };
  globalThis.Worker = class {
    constructor() { worker = this; }
    postMessage({ clock }) {
      this.clock = clock;
      this.onmessage({ data: { ready: true } });
    }
    terminate() { this.terminated = true; }
  };
  const grant = () => {
    const track = new EventTarget();
    track.stop = () => { track.stopped = true; };
    asks.shift().resolve({ getTracks: () => [track], getAudioTracks: () => [track] });
    return track;
  };

  const stops = [];
  const blocks = [];
  const mic = createMicrophone({ onBlock: info => blocks.push(info), onStop: reason => stops.push(reason) });
  assert.equal(asks.length, 0);
  const first = mic.start();
  await assert.rejects(mic.start(), /already/);
  mic.stop();
  assert.equal(await first, false);
  const late = grant();
  const denied = mic.start();
  asks.shift().reject(new Error("Permission denied"));
  await assert.rejects(denied, /Permission denied/);
  assert.equal(late.stopped, true);
  assert.equal(worker.terminated, true);

  const second = mic.start();
  const track = grant();
  assert.equal(await second, true);
  const oldWorker = worker;
  const oldPort = node.port;
  media.dispatchEvent(new Event("devicechange"));
  assert.equal(track.stopped, true);
  assert.equal(oldWorker.terminated, true);
  assert.equal(asks.length, 0);

  const restart = mic.start();
  const current = grant();
  assert.equal(await restart, true);
  assert.ok(worker.clock > oldWorker.clock);
  oldPort.onmessage({ data: { error: "stale" } });
  oldWorker.onmessage({ data: { info: "late" } });
  assert.deepEqual(blocks, []);
  assert.equal(stops.at(-1), "route_changed");
  document.hidden = true;
  document.dispatchEvent(new Event("visibilitychange"));
  assert.equal(current.stopped, true);
  mic.stop();
  assert.deepEqual(stops, ["stopped", "error", "route_changed", "background"]);
});
