// Explicit integration check. Stage the selected language first (docs/WEB.md).
import assert from "node:assert/strict";
import { resolveObjectURL } from "node:buffer";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import { Worker as NodeWorker } from "node:worker_threads";
import { openTinyAsr as browser } from "./browser.mjs";
import { openTinyAsr as node } from "./node.mjs";

const language = process.argv[2] ?? "zh-Hans";
const wasm = new URL("../../target/wasm32-unknown-unknown/release/speech_wasm.wasm", import.meta.url);

test(`Node TinyASR WASM (${language}), one second of silence`, async t => {
  const asr = await node({ language });
  t.after(() => asr.close());
  await assert.rejects(asr.push(new Int16Array(640)), TypeError);
  await assert.rejects(asr.push(new Float32Array(0)), /Empty/);
  await assert.rejects(asr.push(new Float32Array([NaN])), /finite/);
  const samples = new Float32Array(5120);
  const first = asr.push(samples);
  await assert.rejects(asr.push(samples), /Busy/);
  await assert.rejects(asr.finish(), /Busy/);
  const batch = await first;
  assert.equal(samples.length, 5120);
  assert.equal(batch.accepted, samples.length);
  assert.deepEqual(batch.events, [{ type: "partial", open: [], tail: [] }]);
  for (const frames of [5120, 5120, 640]) {
    assert.equal((await asr.push(new Float32Array(frames))).accepted, frames);
  }
  const final = await asr.finish();
  assert.equal(final.stable + final.provisional, "");
  assert.equal(final.revision, 1);
  await assert.rejects(asr.push(samples), /Closed/);
});

test("browser entry with simulated fetch and the actual upstream Worker in Node", async t => {
  let workerReads = 0;
  globalThis.fetch = async (url, options) => {
    assert.equal(options.mode, "same-origin");
    assert.equal(url.protocol, "file:");
    if (url.pathname.endsWith("/worker.js")) workerReads++;
    return new Response(await readFile(url));
  };
  globalThis.Worker = class extends NodeWorker {
    constructor(url) {
      const script = resolveObjectURL(url);
      assert.ok(script instanceof Blob);
      super(new URL("./tinyasr-node-worker.mjs", import.meta.url), { workerData: script });
      this.on("message", data => this.onmessage({ data }));
      this.on("error", error => this.onerror(error));
    }
  };
  const asr = await browser({ language, wasm });
  assert.equal(workerReads, 1);
  t.after(() => asr.close());
  assert.equal((await asr.push(new Float32Array(5120))).revision, 1);
  const outstanding = asr.push(new Float32Array(5120));
  asr.close();
  await assert.rejects(outstanding, /Closed/);
});
