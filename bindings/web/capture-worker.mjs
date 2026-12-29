import { openRuntime } from "./browser.mjs";

// The host connects the source only after ready. PCM then has a single,
// synchronous consumer, even when the worker was slow to initialize.
self.onmessage = async ({ data: { clock } }) => {
  try {
    const runtime = await openRuntime({ clock });
    let nextFrame = null;
    self.onmessage = ({ data: { block, sampleRate, originNs } }) => {
      try {
        const { samples, firstFrame, frames, dropped } = block;
        const timestampNs = originNs + BigInt(firstFrame) * 1_000_000_000n / BigInt(sampleRate);
        const discontinuity = nextFrame === null || firstFrame !== nextFrame || dropped > 0;
        const accepted = runtime.accept({
          samples: samples.subarray(0, frames), channels: 1, sampleRate,
          clock, firstFrame, timestampNs, discontinuity,
        });
        nextFrame = firstFrame + accepted;
        const info = { clock, firstFrame, timestampNs, sampleRate, accepted, discontinuity, dropped };
        self.postMessage({ block, info }, [samples.buffer]);
      } catch (error) {
        self.postMessage({ error: error.message });
      }
    };
    self.postMessage({ ready: true });
  } catch (error) {
    self.postMessage({ error: error.message });
  }
};
