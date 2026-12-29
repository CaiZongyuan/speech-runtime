import { readFile } from "node:fs/promises";
import { Worker } from "node:worker_threads";
import { instantiate } from "./runtime.mjs";
import { openRecognizer } from "./tinyasr.mjs";

const artifact = new URL("../../target/wasm32-unknown-unknown/release/speech_wasm.wasm", import.meta.url);

export async function openRuntime({ wasm = artifact, ...options } = {}) {
  return instantiate(await readFile(wasm), options);
}

export function openTinyAsr(options) {
  return openRecognizer(options, {
    openRuntime,
    async read(url) {
      const bytes = await readFile(url);
      return bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
    },
    startWorker(script, receive, fail) {
      const worker = new Worker(new URL("./tinyasr-node-worker.mjs", import.meta.url), {
        execArgv: [], workerData: new Blob([script]),
      });
      worker.on("message", receive);
      worker.on("error", fail);
      worker.on("messageerror", fail);
      worker.on("exit", code => fail(new Error(`TinyASR worker exited (${code})`)));
      return worker;
    },
  });
}
