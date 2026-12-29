import type { Runtime, RuntimeOptions, TinyAsrOptions, TinyAsrSession } from "./runtime.mjs";
export type * from "./runtime.mjs";

export function openRuntime(options?: RuntimeOptions & { wasm?: string | URL }): Promise<Runtime>;
export function openTinyAsr(options?: TinyAsrOptions): Promise<TinyAsrSession>;
