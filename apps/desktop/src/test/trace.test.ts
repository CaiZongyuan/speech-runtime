import { readFileSync } from "node:fs"
import { expect, test, vi } from "vitest"
import { initial, sessionReducer } from "../session"
import { InvalidTrace, parseTrace, renderedFrames, runScheduler, type Trace } from "../trace"

const fixture = readFileSync("../../benchmarks/fixtures/cancellation-v1.jsonl", "utf8")
const partial = { sequence: 1, revision: 1, type: "partial", raw_text: "React", stable_text: "" }
const replacement = { sequence: 2, revision: 2, type: "replace", raw_text: "React!", stable_text: "React!" }
const trace: Trace = {
  name: "test",
  source: "file",
  rows: parseTrace([partial, replacement].map((row) => JSON.stringify(row)).join("\r\n")),
  peaks: new Map(),
}

test("counts accepted render receipts from the CLI fixture once", () => {
  const rows = parseTrace(fixture)
  expect(rows).toHaveLength(16)
  expect(renderedFrames(rows)).toBe(480)
  expect(renderedFrames(rows.slice(0, 12))).toBe(240)
  expect(() => parseTrace(fixture.split("\n")[0])).toThrow(InvalidTrace)
  expect(() => parseTrace(fixture.replace('"available_ns":0', '"available_ns":2000000'))).toThrow(
    InvalidTrace,
  )
})

test("rejects partial loads, invalid lines, level ranges and mixed sessions", () => {
  for (const invalid of [
    { ...replacement, sequence: 4 },
    { ...replacement, revision: 0 },
    { ...replacement, stable_text: "other" },
    { ...replacement, session_id: 2 },
    { ...replacement, level: 1.1 },
    { ...replacement, raw_text: "x".repeat(65536) },
  ]) {
    expect(() => parseTrace(JSON.stringify(partial) + "\n" + JSON.stringify(invalid))).toThrow(InvalidTrace)
  }
  expect(() => parseTrace("{}")).toThrow(InvalidTrace)
  expect(() => parseTrace(JSON.stringify(partial) + "\n" + fixture)).toThrow(InvalidTrace)
})

test("a delayed tick cannot advance a paused or replaced session", () => {
  const opened = sessionReducer(initial, { type: "open", trace })
  const stale = { type: "tick", trace, cursor: 1 } as const
  const paused = sessionReducer(opened, { type: "pause" })
  expect(sessionReducer(paused, stale)).toBe(paused)
  const second = sessionReducer(opened, { type: "open", trace: { ...trace } })
  expect(sessionReducer(second, stale)).toBe(second)
  const edited = sessionReducer(opened, { type: "edit", text: "React 19" })
  const submitted = sessionReducer(edited, { type: "submit" })
  const finished = sessionReducer(submitted, stale)
  expect(finished.draft).toBe(submitted.draft)
  expect(finished.cursor).toBe(2)
  expect(sessionReducer(finished, { type: "follow" })).toBe(finished)
})

test("native ASR polling preserves word timing and rejects late or discontinuous batches", () => {
  const lines = readFileSync("src/test/recognition-v1.jsonl", "utf8").trim().split(/\r?\n/)
  const [first] = parseTrace(lines[0])
  expect(first).toMatchObject({ open: [{ join: true, end: 0.03125 }], observed_time_ns: 45000000 })
  const next = JSON.parse(lines[1])
  for (const fields of [{ sequence: 1 }, { session_id: 9 }, { observed_time_ns: 1 }, { source_time_ns: 1 }]) {
    expect(() => parseTrace(JSON.stringify({ ...next, ...fields }), first)).toThrow(InvalidTrace)
  }
  const active = sessionReducer(initial, { type: "listen", job: 7 })
  const ended = sessionReducer(active, { type: "end", job: 7 })
  expect(sessionReducer(ended, { type: "append", rows: [first], job: 7, name: "late" })).toBe(ended)
})

test("the NSH bridge matches request IDs, rejects invalid replies and times out", async () => {
  const postMessage = vi.fn()
  window.nsh = { postMessage }
  const send = (message: object) =>
    window.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(message) }))
  const sample = runScheduler("sample")
  const request = JSON.parse(postMessage.mock.calls[0][0])
  expect(request.command).toEqual({ op: "sample" })
  send({ version: 1, id: request.id + 1, error: "replay", line: 4 })
  send({ version: 1, id: request.id, events: parseTrace(fixture), levels: [[4, [0, 0.5]]] })
  expect((await sample).peaks.get(4)).toEqual([0, 0.5])
  const invalid = runScheduler("verify", fixture)
  const verify = JSON.parse(postMessage.mock.calls[1][0])
  expect(verify.command.op).toBe("verify")
  send({ version: 2, id: verify.id, events: [] })
  await expect(invalid).rejects.toThrow("bridge")
  vi.useFakeTimers()
  const timeout = expect(runScheduler("sample")).rejects.toThrow("bridge")
  await vi.advanceTimersByTimeAsync(8000)
  await timeout
})
