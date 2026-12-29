import type { Runtime, RuntimeOptions } from "./runtime.mjs";
export type * from "./runtime.mjs";

export function openRuntime(options?: RuntimeOptions & { wasm?: string | URL }): Promise<Runtime>;
