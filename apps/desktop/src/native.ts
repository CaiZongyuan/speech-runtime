import { useEffect, useRef, useState, type Dispatch } from "react"
import { z } from "zod"
import type { Locale } from "./i18n"
import type { Action } from "./session"
import { parseTrace, requestId, sendRequest, type Observation } from "./trace"

const fault = z.enum([
  "asr_model", "tts_model", "device", "dictionary", "text", "language", "busy", "overrun",
  "trace_limit", "pressure", "asr", "tts", "worker", "stale", "bridge", "shortcut",
])
type Fault = z.infer<typeof fault>
export const shortcutKeys = ["F6", "F7", "F8", "F9"] as const
const shortcutStatus = z.enum(["ready", "preparing", "listening", "finishing", "inserted", "cancelled", "protected"])
const device = z.object({ name: z.string().max(1024), input: z.boolean(), output: z.boolean() })
const update = z.object({
  job: z.int(),
  done: z.boolean(),
  listening: z.boolean(),
  jsonl: z.string().max(256 * 1024),
  levels: z.array(z.number().min(0).max(1)).max(96),
  submitted: z.int().nonnegative().optional(),
  stopped: z.boolean().optional(),
  devices: z.array(device).max(256).optional(),
  fault: fault.optional(),
  shortcut: shortcutStatus.optional(),
  draft: z.string().min(1).max(65536).optional(),
})
const ack = z.object({ job: z.int() })
const response = z.union([z.object({ error: fault }), z.object({ result: z.unknown() })])
type Task = "capture" | "speak" | "devices" | "shortcut"
type Operation = { job: number; type: Task; stopping: boolean; listening: boolean; shortcut?: z.infer<typeof shortcutStatus> }
type Options = {
  key: typeof shortcutKeys[number]
  input: number | null
  output: number | null
  language: "zh" | "en"
  clean: boolean
  dictionary: string
  project: string
}

async function call(action: object, id?: number) {
  const data = response.parse(await sendRequest({ op: "native", action }, id))
  if ("error" in data) throw data.error
  return data.result
}

function cancel(job: number) {
  const command = { op: "native", action: { type: "cancel", job } }
  try {
    window.nsh?.postMessage(JSON.stringify({ version: 1, id: requestId(), command }))
  } catch {
    // NSH also invalidates an abandoned job on reload and lost polling.
  }
}

export function useNative(dispatch: Dispatch<Action>, recognition: Locale) {
  const shortcutAvailable = !!document.querySelector('meta[name="speech-push-to-talk"][content="1"]')
  const [options, setOptions] = useState<Options>({
    input: null, output: null, language: "zh", clean: true, dictionary: "", project: "", key: "F8",
  })
  const [devices, setDevices] = useState<z.infer<typeof device>[]>([])
  const [operation, setOperation] = useState<Operation>()
  const [error, setError] = useState<Fault>()
  const [levels, setLevels] = useState<{ id: number; value: number }[]>([])
  const [submitted, setSubmitted] = useState<number>()
  const [stopped, setStopped] = useState(false)
  const [shortcutDraft, setShortcutDraft] = useState<string>()
  const active = useRef<number | null>(null)

  useEffect(() => {
    function disconnect() {
      const job = active.current
      if (job === null) return
      active.current = null
      cancel(job)
      dispatch({ type: "end", job })
      setOperation(undefined)
    }
    window.addEventListener("pagehide", disconnect)
    return () => {
      window.removeEventListener("pagehide", disconnect)
      disconnect()
    }
  }, [dispatch])

  function report(reason: unknown) {
    setError(fault.safeParse(reason).data ?? "bridge")
  }

  function terms() {
    return { dictionary: options.dictionary.trim(), project: options.project.trim() || null }
  }

  async function clean(text: string) {
    setError(undefined)
    try {
      const result = await call({ type: "clean", text, terms: terms() })
      return z.object({ text: z.string() }).parse(result).text
    } catch (reason) {
      report(reason)
    }
  }

  async function run(type: Task, text?: string) {
    if (active.current !== null) return
    if (type === "shortcut" && (shortcutDraft || !shortcutAvailable)) return
    const job = requestId()
    active.current = job
    setOperation({ type, job, stopping: false, listening: false })
    setError(undefined)
    setLevels([])
    setSubmitted(undefined)
    setStopped(false)
    if (type === "devices") {
      setDevices([])
      setOptions((current) => ({ ...current, input: null, output: null }))
    } else {
      dispatch({ type: "pause" })
    }
    let previous: Observation | undefined
    let listening = false
    let peakId = 0
    try {
      let action: object = { type }
      if (type === "shortcut" || type === "capture") {
        const mode = type === "shortcut" ? { key: options.key } : { clean: options.clean }
        action = { type, language: recognition, device: options.input, terms: terms(), ...mode }
      } else if (type === "speak") {
        action = { type, language: options.language, device: options.output, text, terms: terms() }
      }
      if (ack.parse(await call(action, job)).job !== job) throw "bridge"
      while (active.current === job) {
        const batch = update.parse(await call({ type: "poll", job }))
        if (active.current !== job) return
        if (batch.job !== job) throw "stale"
        if (type === "shortcut") {
          setOperation((current) => current?.job === job && current.shortcut !== batch.shortcut
            ? { ...current, shortcut: batch.shortcut } : current)
          if (batch.done && batch.draft) setShortcutDraft(batch.draft)
        }
        if (type === "capture") {
          const rows = batch.jsonl ? parseTrace(batch.jsonl, previous) : []
          if (rows.some((row) => !("type" in row) || row.language !== recognition)) throw "bridge"
          if (!listening && (batch.listening || rows.length)) {
            listening = true
            dispatch({ type: "listen", job })
            setOperation((current) => current && { ...current, listening: true })
          }
          if (batch.levels.length) {
            const peaks = batch.levels.map((value) => ({ id: ++peakId, value }))
            setLevels((last) => [...last, ...peaks].slice(-96))
          }
          if (rows.length) {
            previous = rows.at(-1)
            dispatch({ type: "append", rows, job, name: "TinyASR · " + recognition })
          }
        }
        if (batch.submitted !== undefined) setSubmitted(batch.submitted)
        if (batch.done) {
          if (batch.fault) report(batch.fault)
          else if (batch.stopped) setStopped(true)
          else if (type === "devices") {
            if (!batch.devices) throw "bridge"
            setDevices(batch.devices)
          } else if (type === "capture" && (!previous || !("type" in previous) || previous.type !== "final")) {
            throw "bridge"
          }
          return
        }
        await new Promise((resolve) => setTimeout(resolve, 60))
      }
    } catch (reason) {
      if (active.current === job) {
        cancel(job)
        report(reason)
      }
    } finally {
      if (active.current === job) {
        active.current = null
        dispatch({ type: "end", job })
        setOperation(undefined)
      }
    }
  }

  async function stop() {
    const job = active.current
    if (job === null) return
    setOperation((current) => current && { ...current, stopping: true })
    try {
      if (ack.parse(await call({ type: "stop", job })).job !== job) throw "bridge"
    } catch (reason) {
      if (active.current === job) {
        cancel(job)
        report(reason)
      }
    }
  }

  return {
    options, setOptions, devices, operation, error, levels, submitted, stopped, run, stop, clean,
    shortcutAvailable, shortcutDraft, clearShortcutDraft: () => setShortcutDraft(undefined),
  }
}
