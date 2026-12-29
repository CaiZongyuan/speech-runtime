import { instantiate } from "./runtime.mjs";
import { openRecognizer } from "./tinyasr.mjs";
export { createMicrophone } from "./microphone.mjs";

const artifact = new URL("./build/speech_wasm.wasm", import.meta.url);

async function read(url) {
  const response = await fetch(url, { mode: "same-origin" });
  if (!response.ok) throw new Error(`Local asset fetch failed (${response.status}) for ${url}`);
  return response.arrayBuffer();
}

export async function openRuntime({ wasm = artifact, ...options } = {}) {
  return instantiate(await read(wasm), options);
}

export function openTinyAsr(options) {
  return openRecognizer(options, {
    openRuntime, read,
    startWorker(script, receive, fail) {
      const url = URL.createObjectURL(new Blob([script], { type: "text/javascript" }));
      let worker;
      try {
        worker = new Worker(url);
      } finally {
        URL.revokeObjectURL(url);
      }
      worker.onmessage = ({ data }) => receive(data);
      worker.onerror = event => fail(new Error(event.message));
      worker.onmessageerror = () => fail(new Error("TinyASR message transfer failed"));
      return worker;
    },
  });
}
