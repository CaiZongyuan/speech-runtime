import { openRuntime, type AudioBlock } from "./node.mjs";

const host = await openRuntime({ session: 7 });
const block: AudioBlock = {
  samples: new Float32Array(160), sampleRate: 16000, channels: 1,
  clock: 1n, firstFrame: 0n, timestampNs: 0n,
};
console.log("Synthetic frames accepted", host.accept(block));
host.suspend("route_changed");
host.resume(2n);
host.accept({ ...block, clock: 2n, timestampNs: 10_000_000n, discontinuity: true });

// These revisions come from the caller, independently of PCM.
host.apply(7, 1, { partial: "Rust" });
host.apply(7, 2, { commit: { append: "Rust SDK", provisional: "" } });
console.log("Caller-supplied text", host.submitTranscript());

const { result } = host.schedule({ op: "submit", session: 7, policy: "queue" });
if ("Err" in result) throw new Error(result.Err);
for (const event of result.Ok) {
  if (event.kind === "started") {
    const request = event.data;
    console.log("Cancel", JSON.stringify(host.schedule({ op: "cancel", request })));
    console.log("Engine returned", JSON.stringify(host.schedule({ op: "release", request })));
  }
}
host.close();
