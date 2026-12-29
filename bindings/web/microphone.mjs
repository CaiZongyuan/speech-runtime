// Call start from a user gesture. Each run has a private Worker and audio clock.
export function createMicrophone({ onBlock, onStop } = {}) {
  let active;
  let clock = 0n;

  function finish(run, reason, error) {
    if (!run || run !== active) return;
    active = undefined;
    run.listeners.abort();
    run.worker?.terminate();
    run.node?.port.close();
    run.source?.disconnect();
    run.node?.disconnect();
    run.stream?.getTracks().forEach(track => track.stop());
    if (run.context && run.context.state !== "closed") void run.context.close();
    run.cancel(false);
    onStop?.(reason, error);
  }

  async function start() {
    if (active) throw new Error("Capture already starting or active");
    if (!globalThis.isSecureContext || !navigator.mediaDevices?.getUserMedia || document.hidden) {
      throw new Error("Capture needs a visible, secure page with microphone support");
    }
    const run = { listeners: new AbortController() };
    const cancelled = new Promise(resolve => { run.cancel = resolve; });
    const options = { signal: run.listeners.signal };
    active = run;
    try {
      document.addEventListener("visibilitychange", () => {
        if (document.hidden) finish(run, "background");
      }, options);
      window.addEventListener("pagehide", () => finish(run, "background"), options);

      const context = new AudioContext();
      run.context = context;
      if (!context.audioWorklet || !globalThis.AudioWorkletNode) throw new Error("AudioWorklet unavailable");
      const worker = new Worker(new URL("./capture-worker.mjs", import.meta.url), { type: "module" });
      run.worker = worker;
      const ready = new Promise((resolve, reject) => {
        worker.onerror = event => reject(new Error(event.message));
        worker.onmessage = ({ data }) => {
          if (data.ready) resolve();
          else reject(new Error(data.error));
        };
      });
      worker.postMessage({ clock: ++clock });
      const permission = navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1 } }).then(stream => {
        if (run !== active) {
          stream.getTracks().forEach(track => track.stop());
          return;
        }
        run.stream = stream;
        const [track] = stream.getAudioTracks();
        track.addEventListener("ended", () => finish(run, "device_lost"), options);
        track.addEventListener("mute", () => finish(run, "interruption"), options);
        navigator.mediaDevices.addEventListener("devicechange", () => finish(run, "route_changed"), options);
      });
      const loaded = Promise.all([
        ready, permission, context.resume(),
        context.audioWorklet.addModule(new URL("./capture-worklet.mjs", import.meta.url)),
      ]);
      await Promise.race([loaded, cancelled]);
      if (run !== active) return false;
      if (context.state !== "running") throw new Error("Audio context did not start");
      context.addEventListener("statechange", () => {
        if (context.state !== "running") finish(run, "interruption");
      }, options);

      const node = new AudioWorkletNode(context, "speech-capture", {
        channelCount: 1, channelCountMode: "explicit", outputChannelCount: [1],
      });
      run.node = node;
      const { sampleRate } = context;
      const originMs = Math.max(0, performance.now() - context.currentTime * 1000);
      const originNs = BigInt(Math.round(originMs * 1e6));
      const fail = message => finish(run, "error", new Error(message));
      node.onprocessorerror = () => fail("Capture processor failed");
      node.port.onmessageerror = () => fail("Capture transfer failed");
      node.port.onmessage = ({ data: block }) => {
        if (run !== active) return;
        if (block.error) return fail(block.error);
        worker.postMessage({ block, sampleRate, originNs }, [block.samples.buffer]);
      };
      worker.onerror = event => fail(event.message);
      worker.onmessageerror = () => fail("Worker transfer failed");
      worker.onmessage = ({ data: { block, info, error } }) => {
        if (run !== active) return;
        if (error) return fail(error);
        node.port.postMessage(block, [block.samples.buffer]);
        onBlock?.(info);
      };
      run.source = context.createMediaStreamSource(run.stream);
      run.source.connect(node);
      node.connect(context.destination);
      return true;
    } catch (error) {
      if (run !== active) return false;
      finish(run, "error", error);
      throw error;
    }
  }

  return { start, stop: () => finish(active, "stopped") };
}
