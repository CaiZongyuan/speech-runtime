import type { Runtime, RuntimeOptions, SuspendReason } from "./runtime.mjs";
export type * from "./runtime.mjs";

export function openRuntime(options?: RuntimeOptions & { wasm?: string | URL }): Promise<Runtime>;

export interface CaptureInfo {
  clock: bigint;
  firstFrame: number;
  timestampNs: bigint;
  sampleRate: number;
  accepted: number;
  discontinuity: boolean;
  dropped: number;
}

export function createMicrophone(options?: {
  onBlock?(info: CaptureInfo): void;
  onStop?(reason: SuspendReason | "stopped" | "device_lost" | "error", error?: Error): void;
}): { start(): Promise<boolean>; stop(): void };
