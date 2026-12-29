import { directory, modelFor, verify } from "./tinyasr-assets.mjs";

function wordsText(words, prefix = "") {
  let text = "";
  let previous = prefix;
  for (const word of words) {
    if (previous && !previous.endsWith("\n") && !word.join && !word.text.startsWith("\n")) text += " ";
    text += word.text;
    previous = word.text;
  }
  return text;
}

// Preserve the timed words and EOU diagnostics in the raw batch. Only text
// events advance the Rust transcript's contiguous revision counter.
export function applyEvents(host, session, transcript, events) {
  for (const event of events) {
    let update;
    switch (event.type) {
      case "partial":
        update = { partial: wordsText([...event.open, ...event.tail], transcript.stable) };
        break;
      case "commit":
        update = { commit: { append: wordsText(event.words, transcript.stable), provisional: "" } };
        break;
      case "replace":
        update = { replace: wordsText(event.words) };
        break;
      case "eou":
        continue;
      default:
        throw new Error("Unknown TinyASR event");
    }
    transcript = host.apply(session, transcript.revision + 1, update);
  }
  return transcript;
}

export async function openRecognizer({ language = "zh-Hans", session = 1, maxBytes, wasm } = {}, platform) {
  const file = modelFor(language);
  const load = async name => verify(name, await platform.read(new URL(name, directory)));
  const script = await load("worker.js");
  const [engine, vad, model] = await Promise.all([load("tinyasr.wasm"), load("silero_vad.onnx"), load(file)]);
  const host = await platform.openRuntime({ session, maxBytes, wasm });
  let worker;
  let pending;
  let closed = false;
  let firstFrame = 0n;
  let lastCommit = 0n;
  let transcript = { revision: 0, stable: "", provisional: "" };

  function close(error = new Error("Closed")) {
    if (closed) return;
    closed = true;
    pending?.reject(error);
    pending = undefined;
    worker?.terminate();
    host.close();
  }

  function receive(message) {
    if (closed) return;
    if (message.type === "error") return close(new Error(message.text));
    // Stop sends the final event batch before the separate stopped acknowledgement.
    if (pending?.expected === "stopped" && message.type === "events") {
      pending.events = message.ev;
      return;
    }
    if (!pending || message.type !== pending.expected) return close(new Error("Unexpected TinyASR reply"));
    pending.resolve(message.ev ?? pending.events);
    pending = undefined;
  }

  function exchange(message, expected, transfer = []) {
    return new Promise((resolve, reject) => {
      pending = { expected, resolve, reject };
      worker.postMessage(message, transfer);
    });
  }

  try {
    worker = platform.startWorker(script, receive, close);
    await exchange({ type: "init", wasm: engine, vad, threads: 1 }, "ready", [engine, vad]);
    await exchange({ type: "model", file, buf: model }, "loaded", [model]);
    // Empty replay acknowledges session creation before the first push.
    await exchange({ type: "replay", file, lang: language, chunks: [] }, "events");
  } catch (error) {
    close();
    throw error;
  }

  function checkReady() {
    if (closed) throw new Error("Closed");
    if (pending) throw new Error("Busy");
  }

  async function batch(message, expected, accepted, transfer) {
    try {
      const events = await exchange(message, expected, transfer);
      transcript = applyEvents(host, session, transcript, events);
      for (const event of events) {
        if (event.type !== "commit") continue;
        const end = event.words.at(-1)?.end;
        if (Number.isFinite(end) && end >= 0) {
          const frame = BigInt(Math.floor(end * 16000));
          if (frame > lastCommit) lastCommit = frame > firstFrame ? firstFrame : frame;
        }
      }
      return { accepted, events, ...transcript };
    } catch (error) {
      close();
      throw error;
    }
  }

  return {
    async push(samples) {
      checkReady();
      if (!(samples instanceof Float32Array)) throw new TypeError("Expected mono Float32Array at 16000 Hz");
      if (samples.length > 32768) throw new RangeError("TransferLimit");
      if (firstFrame + BigInt(samples.length) > 3600n * 16000n ||
          firstFrame - lastCommit + BigInt(samples.length) > 120n * 16000n) {
        throw new RangeError("SessionLimit: finish and start a new recognizer");
      }
      const x = new Float32Array(samples);
      if (!x.every(Number.isFinite)) throw new RangeError("Expected finite samples");
      const accepted = host.accept({
        samples: x, firstFrame, timestampNs: firstFrame * 62500n, sampleRate: 16000, channels: 1, clock: 1,
      });
      firstFrame += BigInt(accepted);
      return batch({ type: "audio", x }, "events", accepted, [x.buffer]);
    },
    async finish() {
      checkReady();
      try {
        return await batch({ type: "stop" }, "stopped", 0);
      } finally {
        close();
      }
    },
    close: () => close(),
  };
}
