import { parentPort } from "node:worker_threads";

// Supply the classic Web Worker globals used by the pinned single-thread engine.
globalThis.self = globalThis;
globalThis.onmessage = null;
globalThis.postMessage = data => parentPort.postMessage(data);
await import("./build/tinyasr/worker.js");
parentPort.on("message", data => globalThis.onmessage({ data }));
