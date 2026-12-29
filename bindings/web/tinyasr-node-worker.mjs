import { parentPort, workerData } from "node:worker_threads";

// Supply the classic Web Worker globals used by the pinned single-thread engine.
globalThis.self = globalThis;
globalThis.onmessage = null;
globalThis.postMessage = data => parentPort.postMessage(data);
// The parent already checked the exact bytes. A second filesystem read could
// execute different code after a concurrent asset update.
const source = Buffer.from(await workerData.arrayBuffer()).toString("base64");
await import(`data:text/javascript;base64,${source}`);
parentPort.on("message", data => globalThis.onmessage({ data }));
