const encoder = new TextEncoder();
const decoder = new TextDecoder();

function position(value) {
  if (typeof value !== "bigint" && !Number.isSafeInteger(value)) {
    throw new RangeError("Expected bigint or safe integer position");
  }
  return value.toString();
}

function checkInteger(key, value) {
  if (typeof value === "number" && !Number.isSafeInteger(value)) {
    throw new RangeError(`Unsafe integer in ${key}`);
  }
  return value;
}

// A new instance owns each stream, transcript and scheduler. Keep linear memory
// private and acquire fresh views after any call that can grow it.
export async function instantiate(bytes, options = {}) {
  const { instance } = await WebAssembly.instantiate(bytes);
  const { exports } = instance;
  if (!exports.speech_v1_dispatch || !exports.speech_v1_buffer || !exports.speech_v1_reply) {
    throw new Error("Incompatible speech WASM ABI");
  }
  return bind(exports, options);
}

function bind(wasm, options) {
  const { clock = 1n, session = 1, maxBytes = 16384, running = 1, waiting = 1, pendingBlocks = 2 } = options;

  function write(kind, Type, source) {
    const { length } = source;
    const ptr = wasm.speech_v1_buffer(kind, length) >>> 0;
    if (!ptr) throw new RangeError("TransferLimit");
    new Type(wasm.memory.buffer, ptr, length).set(source);
  }

  function call(command, samples) {
    if (!wasm) throw new Error("Closed");
    write(0, Uint8Array, encoder.encode(JSON.stringify(command, checkInteger)));
    if (samples instanceof Float32Array) write(1, Float32Array, samples);
    if (samples instanceof Int16Array) write(2, Int16Array, samples);
    const length = wasm.speech_v1_dispatch();
    const ptr = wasm.speech_v1_reply() >>> 0;
    const reply = decoder.decode(new Uint8Array(wasm.memory.buffer, ptr, length));
    const result = JSON.parse(reply, checkInteger);
    if ("Err" in result) throw new Error(result.Err);
    return result.Ok;
  }

  function stream(command) {
    const { state, clock, nextFrame } = call(command);
    return { state, clock: BigInt(clock), nextFrame: nextFrame === null ? null : BigInt(nextFrame) };
  }

  call({
    open: { clock: position(clock), session, max_bytes: maxBytes, running, waiting, pending_blocks: pendingBlocks },
  });
  return {
    accept({ samples, clock, firstFrame, timestampNs, sampleRate, channels, discontinuity = false }) {
      if (!(samples instanceof Float32Array || samples instanceof Int16Array)) {
        throw new TypeError("Expected Float32Array or Int16Array");
      }
      return call({
        accept: {
          clock: position(clock),
          first_frame: position(firstFrame),
          timestamp_ns: position(timestampNs),
          sample_rate: sampleRate,
          channels,
          discontinuity,
        },
      }, samples);
    },
    stream: () => stream("stream"),
    suspend: reason => stream({ suspend: reason }),
    resume: clock => stream({ resume: position(clock) }),
    fault: reason => stream({ fault: reason }),
    reset: () => stream("reset"),
    apply: (session, revision, update) => call({ apply: { session, revision, update } }),
    submitTranscript: () => Object.freeze(call("submit_transcript")),
    schedule: input => call({ schedule: input }),
    close() {
      wasm = null;
    },
  };
}
