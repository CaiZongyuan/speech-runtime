import { instantiate } from "./runtime.mjs";
export { createMicrophone } from "./microphone.mjs";

const artifact = new URL("./build/speech_wasm.wasm", import.meta.url);

export async function openRuntime({ wasm = artifact, ...options } = {}) {
  const response = await fetch(wasm, { mode: "same-origin" });
  if (!response.ok) throw new Error(`WASM fetch failed (${response.status})`);
  return instantiate(await response.arrayBuffer(), options);
}
