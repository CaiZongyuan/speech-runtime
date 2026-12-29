export type Position = number | bigint;
export type SuspendReason = "route_changed" | "interruption" | "background";
export type AudioFault = "permission_denied" | "device_lost" | "device_failure";

export interface RuntimeOptions {
  clock?: Position;
  session?: number;
  maxBytes?: number;
  running?: number;
  waiting?: number;
  pendingBlocks?: number;
}

export interface AudioBlock {
  samples: Float32Array | Int16Array;
  sampleRate: number;
  channels: number;
  clock: Position;
  firstFrame: Position;
  timestampNs: Position;
  discontinuity?: boolean;
}

export interface Stream {
  state: "Active" | "Stopped" | `Suspended(${string})` | `Faulted(${string})`;
  clock: bigint;
  nextFrame: bigint | null;
}

export type Update =
  | { partial: string }
  | { commit: { append: string; provisional: string } }
  | { replace: string };

export interface RequestId {
  session: number;
  generation: number;
}

export interface Receipt {
  request: RequestId;
  segment: number;
  first_frame: number;
  frames: number;
}

export type Command =
  | { op: "submit"; session: number; policy: "queue" | "reject" | "replace" }
  | { op: "token" | "cancel" | "release"; request: RequestId }
  | { op: "pcm"; request: RequestId; segment: number; frames: number }
  | { op: "render"; receipt: Receipt }
  | { op: "cutoff"; request: RequestId; success: boolean }
  | { op: "end" };

export type SchedulerEvent =
  | { kind: "queued" | "started" | "invalidated" | "cutoff_required" | "cancelled"
      | "output_fault" | "released" | "token_accepted"; data: RequestId }
  | { kind: "pcm_queued" | "rendered" | "duplicate_receipt"; data: Receipt };

export type SchedulerError = "invalid_capacity" | "id_exhausted" | "busy" | "stale"
  | "invalid_state" | "invalid_range" | "backpressure" | "scheduler_closed";

export interface Runtime {
  accept(block: AudioBlock): number;
  stream(): Stream;
  suspend(reason: SuspendReason): Stream;
  resume(clock: Position): Stream;
  fault(reason: AudioFault): Stream;
  reset(): Stream;
  apply(session: number, revision: number, update: Update): {
    revision: number; stable: string; provisional: string;
  };
  submitTranscript(): Readonly<{ session: number; sourceRevision: number; text: string }>;
  schedule(input: Command): {
    result: { Ok: SchedulerEvent[] } | { Err: SchedulerError };
    waiting: number;
    idle: boolean;
  };
  close(): void;
}

export function instantiate(bytes: ArrayBuffer | Uint8Array, options?: RuntimeOptions): Promise<Runtime>;

export interface TinyAsrOptions {
  language?: "zh-Hans" | "zh-Hant" | "en";
  session?: number;
  maxBytes?: number;
  wasm?: string | URL;
}

export interface TinyAsrWord {
  text: string;
  start: number;
  end: number;
  join?: boolean;
}

export type TinyAsrEvent =
  | { type: "partial"; open: TinyAsrWord[]; tail: TinyAsrWord[] }
  | { type: "commit" | "replace"; words: TinyAsrWord[] }
  | { type: "eou"; at: number; p: number };

export interface TinyAsrBatch {
  accepted: number;
  events: TinyAsrEvent[];
  revision: number;
  stable: string;
  provisional: string;
}

export interface TinyAsrSession {
  /** Await each contiguous mono 16 kHz block before sending the next. */
  push(samples: Float32Array): Promise<TinyAsrBatch>;
  finish(): Promise<TinyAsrBatch>;
  close(): void;
}
