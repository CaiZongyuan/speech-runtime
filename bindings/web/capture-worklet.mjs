// Eight transferable buffers bound the whole round trip through the worker and
// the main thread. An exhausted pool drops a quantum without blocking audio.
class Capture extends AudioWorkletProcessor {
  constructor() {
    super();
    this.pool = Array.from({ length: 8 }, () => ({
      samples: new Float32Array(2048), frames: 0, firstFrame: 0, dropped: 0,
    }));
    this.transfer = [null];
    this.port.onmessage = ({ data }) => this.pool.push(data);
    this.dropped = 0;
  }

  process(inputs) {
    const mono = inputs[0][0];
    if (!mono?.length) return true;
    const block = this.pool.pop();
    if (!block) {
      this.dropped += mono.length;
      return true;
    }
    if (mono.length > block.samples.length) {
      this.port.postMessage({ error: "Audio quantum exceeds capture buffer" });
      return false;
    }
    block.samples.set(mono);
    block.frames = mono.length;
    block.firstFrame = currentFrame;
    block.dropped = this.dropped;
    this.dropped = 0;
    this.transfer[0] = block.samples.buffer;
    this.port.postMessage(block, this.transfer);
    // Leave the output silent. The microphone is never monitored on speakers.
    return true;
  }
}

registerProcessor("speech-capture", Capture);
