import { z } from "zod"

const count = z.int().nonnegative()
const level = z.number().min(0).max(1)
const request = z.object({ session: count, generation: count })
const receipt = z.object({
  request,
  segment: count,
  first_frame: count,
  frames: z.int().positive(),
})
const action = z.union([
  z.object({ kind: z.enum(["rendered", "duplicate_receipt", "pcm_queued"]), data: receipt }),
  z.object({
    kind: z.enum([
      "queued",
      "started",
      "invalidated",
      "cutoff_required",
      "cancelled",
      "output_fault",
      "released",
      "token_accepted",
    ]),
    data: request,
  }),
])
const scheduler = z.object({
  schema: z.literal("speech.scheduler.v1"),
  sequence: count,
  source_ns: count,
  available_ns: count,
  input: z.discriminatedUnion("op", [
    z.object({ op: z.literal("submit"), session: count, policy: z.enum(["queue", "reject", "replace"]) }),
    z.object({ op: z.literal("pcm"), request, segment: count, frames: count }),
    z.object({ op: z.literal("render"), receipt }),
    z.object({ op: z.literal("cutoff"), request, success: z.boolean() }),
    z.object({ op: z.enum(["token", "release", "cancel"]), request }),
    z.object({ op: z.literal("end") }),
  ]),
  result: z.union([
    z.strictObject({ Ok: z.array(action) }),
    z.strictObject({
      Err: z.enum([
        "invalid_capacity",
        "id_exhausted",
        "busy",
        "stale",
        "invalid_state",
        "invalid_range",
        "backpressure",
        "scheduler_closed",
      ]),
    }),
  ]),
  waiting: count,
})
const word = z.object({ text: z.string(), start: z.number(), end: z.number(), join: z.boolean().optional() })
const asr = z.object({
  sequence: count,
  revision: count,
  type: z.enum(["partial", "commit", "replace", "eou", "final"]),
  raw_text: z.string(),
  stable_text: z.string(),
  text: z.string().optional(),
  cleanup_fallback: z.boolean().optional(),
  schema_version: z.literal(1).optional(),
  segment_id: count.optional(),
  language: z.enum(["en", "zh-Hans", "zh-Hant"]).optional(),
  source_time_ns: count.optional(),
  observed_time_ns: count.optional(),
  words: z.array(word).optional(),
  open: z.array(word).optional(),
  tail: z.array(word).optional(),
  at: z.number().optional(),
  p: level.optional(),
  session_id: z.union([count, z.string()]).optional(),
  available_ns: count.optional(),
  source_ns: count.optional(),
  level: level.optional(),
  levels: z.array(level).max(256).optional(),
})
const record = z.union([asr, scheduler])
export type Observation = z.infer<typeof record>
export type Trace = {
  name: string
  rows: Observation[]
  peaks: Map<number, number[]>
  source: "file" | "verified" | "sample" | "capture"
}
export const maxBytes = 2 * 1024 * 1024
const maxRows = 4096

export class InvalidTrace extends Error {
  constructor(readonly line?: number) {
    super("invalid_trace")
  }
}

export function parseTrace(contents: string, prior?: Observation): Observation[] {
  const encoder = new TextEncoder()
  if (encoder.encode(contents).length > maxBytes) throw new InvalidTrace()
  const lines = contents
    .replace(/^\uFEFF/, "")
    .replace(/\r?\n$/, "")
    .split("\n", maxRows + 1)
  if (lines.length > maxRows) throw new InvalidTrace(maxRows + 1)
  const rows: Observation[] = []
  let clock = prior?.available_ns ?? 0
  for (const [index, line] of lines.entries()) {
    try {
      if (encoder.encode(line).length > 65536) throw new Error()
      const row = record.parse(JSON.parse(line))
      const previous = rows.at(-1) ?? prior
      const isAsr = "type" in row
      if (previous && (row.sequence !== previous.sequence + 1 || isAsr !== ("type" in previous))) {
        throw new Error()
      }
      if (row.available_ns !== undefined) {
        if (row.available_ns < clock || (row.source_ns ?? 0) > row.available_ns) throw new Error()
        clock = row.available_ns
      }
      if (isAsr) {
        if (!row.raw_text.startsWith(row.stable_text)) throw new Error()
        if (
          previous &&
          "type" in previous &&
          (previous.type === "final" ||
            row.session_id !== previous.session_id ||
            row.revision < previous.revision ||
            (row.observed_time_ns ?? Infinity) < (previous.observed_time_ns ?? 0) ||
            (row.source_time_ns ?? Infinity) < (previous.source_time_ns ?? 0))
        ) {
          throw new Error()
        }
      } else if (row.sequence !== index + 1 || (row.input.op === "end") !== (index === lines.length - 1)) {
        throw new Error()
      }
      rows.push(row)
    } catch {
      throw new InvalidTrace(index + 1)
    }
  }
  return rows
}

export function eventName(row: Observation) {
  if ("type" in row) return row.type
  if ("Err" in row.result) return row.input.op + " · " + row.result.Err
  return row.result.Ok.map((event) => event.kind).join(" · ") || row.input.op
}

export function renderedFrames(rows: Observation[]) {
  let total = 0
  for (const row of rows) {
    if ("result" in row && "Ok" in row.result) {
      for (const action of row.result.Ok) {
        if (action.kind === "rendered") total += action.data.frames
      }
    }
  }
  return total
}

declare global {
  interface Window {
    nsh?: { postMessage(message: string): void }
  }
}

const reply = z.object({
  id: count,
  version: z.literal(1),
  events: z.array(scheduler).min(1).max(maxRows),
  levels: z.array(z.tuple([count, z.array(level).max(256)])).max(maxRows),
})
let nextId = crypto.getRandomValues(new Uint32Array(1))[0]

export function requestId() {
  nextId = (nextId + 1) >>> 0
  return nextId
}

export function sendRequest(command: object, id = requestId()): Promise<unknown> {
  return new Promise((resolve, reject) => {
    const timeout = window.setTimeout(fail, 8000)
    function cleanup() {
      clearTimeout(timeout)
      window.removeEventListener("message", receive)
    }
    function fail() {
      cleanup()
      reject(new Error("bridge"))
    }
    function receive(event: MessageEvent) {
      if (event.source !== null || typeof event.data !== "string") return
      try {
        const data = JSON.parse(event.data)
        if (data?.id !== id) return
        cleanup()
        if (data.version === 1 && data.error === "replay" && Number.isSafeInteger(data.line)) {
          reject(new InvalidTrace(data.line))
          return
        }
        if (data.version !== 1) return fail()
        resolve(data)
      } catch {
        fail()
      }
    }
    window.addEventListener("message", receive)
    try {
      if (!window.nsh) return fail()
      window.nsh.postMessage(JSON.stringify({ version: 1, id, command }))
    } catch {
      fail()
    }
  })
}

export async function runScheduler(name: string, trace?: string): Promise<Trace> {
  const command = trace === undefined ? { op: "sample" } : { op: "verify", trace }
  const response = reply.parse(await sendRequest(command))
  return {
    name,
    rows: response.events,
    peaks: new Map(response.levels),
    source: trace === undefined ? "sample" : "verified",
  }
}

export async function openTrace(file: File): Promise<Trace> {
  if (file.size > maxBytes) throw new InvalidTrace()
  let contents: string
  try {
    contents = new TextDecoder("utf-8", { fatal: true }).decode(await file.arrayBuffer())
  } catch {
    throw new InvalidTrace()
  }
  const rows = parseTrace(contents)
  if (window.nsh && "input" in rows[0]) return runScheduler(file.name, contents)
  const peaks = new Map<number, number[]>()
  for (const row of rows) {
    if (!("type" in row)) continue
    if (row.levels) peaks.set(row.sequence, row.levels)
    else if (row.level !== undefined) peaks.set(row.sequence, [row.level])
  }
  return { name: file.name, rows, peaks, source: "file" }
}
