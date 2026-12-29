import { readFile } from "node:fs/promises";
import { instantiate } from "./runtime.mjs";

const artifact = new URL("../../target/wasm32-unknown-unknown/release/speech_wasm.wasm", import.meta.url);

export async function openRuntime({ wasm = artifact, ...options } = {}) {
  return instantiate(await readFile(wasm), options);
}
