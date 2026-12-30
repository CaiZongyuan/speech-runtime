import { useEffect, useRef, useState, type Dispatch } from "react"
import { z } from "zod"
import type { Locale } from "./i18n"
import type { Action } from "./session"
import { catalogSchema, modelInfo, reconcile, rememberSelection, savedSelection, type Catalog } from "./providers"
import { parseTrace, requestId, sendRequest, type Observation } from "./trace"

const fault = z.enum([
  "asr_model", "tts_model", "device", "dictionary", "text", "language", "busy", "overrun",
  "trace_limit", "pressure", "asr", "tts", "worker", "stale", "bridge", "shortcut",
  "responder", "realtime", "provider", "mili_model", "mili",
  "tts_input", "tts_truncated", "tts_output", "tts_empty", "tts_memory",
])
type Fault = z.infer<typeof fault>
export const shortcutKeys = ["F6", "F7", "F8", "F9"] as const
const ttsEngine = z.enum(["neutts", "mili"])
export const miliVoices = ["suqing", "linxi", "luchuan"] as const
const shortcutStatus = z.enum(["ready", "preparing", "listening", "finishing", "inserted", "cancelled", "protected"])
const device = z.object({ name: z.string().max(1024), input: z.boolean(), output: z.boolean() })
const peaks = z.array(z.number().min(0).max(1)).max(96)
const milliseconds = z.int().nonnegative()
const turn = z.object({
  number: z.int().positive(),
  status: z.enum(["running", "completed", "interrupted", "failed", "silent"]),
  elapsed_ms: milliseconds,
  endpoint: z.enum(["recognizer", "silence"]),
  speech_ms: milliseconds.nullable(),
  asr_ms: milliseconds.nullable(),
  endpoint_ms: milliseconds.nullable(),
  offsets: z.object({
    worker: milliseconds.optional(), output_ready: milliseconds.optional(), request: milliseconds.optional(),
    response_headers: milliseconds.optional(), first_event: milliseconds.optional(), first_reasoning: milliseconds.optional(),
    first_text: milliseconds.optional(), response_end: milliseconds.optional(), synthesis_end: milliseconds.optional(),
    first_render: milliseconds.optional(), playback_end: milliseconds.optional(),
  }),
  first_segment_ms: milliseconds.nullable(), first_pcm_ms: milliseconds.nullable(),
  input: z.string().max(4096), reply: z.string().max(4096), spoken: z.string().max(4096),
  segments: z.int().nonnegative(), first_boundary: z.string().nullable(),
  failed_segment: z.int().positive().nullable(), fault: fault.nullable(), status_code: z.int().nullable(),
  reasoning_tokens: z.int().nonnegative().nullish(),
  history: z.array(z.object({ user: z.string().max(4096), assistant: z.string().max(4096) })).max(3).default([]),
})
const monitor = z.object({
  context: z.object({
    mode: z.enum(["echo", "fixed", "provider", "http"]),
    model: z.string().nullable(), provider: z.string().nullable(), origin: z.string().nullable(),
    protocol: z.string().nullable(), instructions: z.string().nullable(),
    requested_effort: z.string().nullish(),
    tts_engine: ttsEngine.optional(), mili_voice: z.string().nullish(),
    language: z.string(), speech_language: z.string(), hotwords: z.array(z.string()).max(32),
  }),
  asr_load_ms: milliseconds.nullable(), tts_load_ms: milliseconds.nullable(),
  turns: z.array(turn).max(10),
})
export type Diagnostics = z.infer<typeof monitor>
export type Turn = z.infer<typeof turn>
const realtime = z.object({
  monitor: monitor.optional(),
  phase: z.enum(["preparing", "listening", "thinking", "speaking", "paused"]),
  elapsed_ms: z.int().nonnegative(),
  turns: z.int().nonnegative(),
  interruptions: z.int().nonnegative(),
  first_pcm_ms: z.number().nonnegative().nullable(),
  input_levels: peaks,
  output_levels: peaks,
  messages: z.array(z.object({
    id: z.int().nonnegative(),
    role: z.enum(["user", "assistant"]),
    text: z.string().max(8192),
    state: z.enum(["partial", "final", "interrupted"]),
  })).max(24),
})
export type RealtimeSnapshot = z.infer<typeof realtime>
export type ReplyMode = "echo" | "fixed" | "http" | "provider"
const update = z.object({
  job: z.int(),
  done: z.boolean(),
  listening: z.boolean(),
  jsonl: z.string().max(256 * 1024),
  levels: peaks,
  realtime: realtime.optional(),
  catalog: catalogSchema.optional(),
  submitted: z.int().nonnegative().optional(),
  stopped: z.boolean().optional(),
  devices: z.array(device).max(256).optional(),
  fault: fault.optional(),
  shortcut: shortcutStatus.optional(),
  draft: z.string().min(1).max(65536).optional(),
})
const ack = z.object({ job: z.int() })
const response = z.union([z.object({ error: fault }), z.object({ result: z.unknown() })])
type Task = "capture" | "speak" | "devices" | "shortcut" | "realtime" | "providers"
type Operation = { job: number; type: Task; stopping: boolean; listening: boolean; shortcut?: z.infer<typeof shortcutStatus> }
type Options = {
  key: typeof shortcutKeys[number]
  input: number | null
  output: number | null
  ttsEngine: z.infer<typeof ttsEngine>
  neuttsLanguage: "zh" | "en"
  miliVoice: typeof miliVoices[number]
  clean: boolean
  dictionary: string
  project: string
  responder: ReplyMode
  reply: string
  endpoint: string
  model: string
  voiceMode: boolean
  rememberTurns: boolean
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
    input: null, output: null, clean: true, dictionary: "", project: "", key: "F8",
    ttsEngine: "neutts", neuttsLanguage: "zh", miliVoice: "suqing",
    responder: "echo", reply: "", endpoint: "", model: "",
    voiceMode: true, rememberTurns: false,
  })
  const [devices, setDevices] = useState<z.infer<typeof device>[]>([])
  const [operation, setOperation] = useState<Operation>()
  const [error, setError] = useState<{ task: Task | "clean"; reason: Fault }>()
  const [levels, setLevels] = useState<{ id: number; value: number }[]>([])
  const [submitted, setSubmitted] = useState<number>()
  const [stopped, setStopped] = useState(false)
  const [shortcutDraft, setShortcutDraft] = useState<string>()
  const [conversation, setConversation] = useState<RealtimeSnapshot>()
  const [catalog, setCatalog] = useState<Catalog>()
  const [selection, setSelection] = useState(savedSelection)
  const [saved, setSaved] = useState(true)
  const selected = modelInfo(catalog, selection)
  const active = useRef<number | null>(null)

  useEffect(() => {
    function disconnect() {
      setConversation(undefined)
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

  function report(task: Task | "clean", reason: unknown) {
    setError({ task, reason: fault.safeParse(reason).data ?? "bridge" })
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
      report("clean", reason)
    }
  }

  async function run(type: Task, text?: string) {
    if (active.current !== null) return
    if (type === "shortcut" && (shortcutDraft || !shortcutAvailable)) return
    if (type === "realtime" && options.responder === "provider" && !selected.ready) return
    const job = requestId()
    active.current = job
    setOperation({ type, job, stopping: false, listening: false })
    setError(undefined)
    if (type !== "providers") {
      setLevels([])
      setSubmitted(undefined)
      setStopped(false)
    }
    if (type === "devices") {
      setDevices([])
      setOptions((current) => ({ ...current, input: null, output: null }))
    } else if (type !== "providers") {
      dispatch({ type: "pause" })
    }
    let previous: Observation | undefined
    let listening = false
    let peakId = 0
    try {
      const mili = options.ttsEngine === "mili" && { tts_engine: options.ttsEngine, mili_voice: options.miliVoice }
      const speechLanguage = mili ? "zh" : options.neuttsLanguage
      let action: object = { type }
      if (type === "shortcut" || type === "capture") {
        const mode = type === "shortcut" ? { key: options.key } : { clean: options.clean }
        action = { type, language: recognition, device: options.input, terms: terms(), ...mode }
      } else if (type === "speak") {
        action = { type, language: speechLanguage, device: options.output, text, terms: terms(), ...mili }
      } else if (type === "realtime") {
        action = {
          type, language: recognition, speech_language: speechLanguage, ...mili,
          device: options.input, output_device: options.output, terms: terms(),
          responder: options.responder,
          reply: options.responder === "fixed" ? options.reply.trim() : "",
          endpoint: options.responder === "http" ? options.endpoint.trim() : "",
          model: options.responder === "http" ? options.model.trim() : "",
          ...(options.responder === "provider" && { provider: selection.provider, model: selection.model.trim() }),
          ...((options.responder === "http" || options.responder === "provider") && {
            voice_mode: options.voiceMode, remember_turns: options.rememberTurns,
          }),
        }
      }
      if (ack.parse(await call(action, job)).job !== job) throw "bridge"
      if (active.current !== job) return
      if (type === "realtime") {
        setConversation(undefined)
        if (options.responder === "provider") setSaved(rememberSelection(selection))
      }
      while (active.current === job) {
        const batch = update.parse(await call({ type: "poll", job }))
        if (active.current !== job) return
        if (batch.job !== job) throw "stale"
        if (type === "realtime" && batch.realtime) setConversation(batch.realtime)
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
          if (batch.fault) report(type, batch.fault)
          else if (batch.stopped) setStopped(type !== "realtime")
          else if (type === "devices") {
            if (!batch.devices) throw "bridge"
            setDevices(batch.devices)
          } else if (type === "providers") {
            const next = batch.catalog
            if (!next) throw "provider"
            setCatalog(next)
            setSelection(previous => reconcile(next, previous))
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
        report(type, reason)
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
        report(operation?.type ?? "capture", reason)
      }
    }
  }

  return {
    options, setOptions, devices, operation, levels, submitted, stopped, run, stop, clean,
    catalog, selection, selected, setSelection, saved,
    useProvider() {
      if (!selected.ready || active.current !== null) return
      setSaved(rememberSelection(selection))
      setOptions(current => ({ ...current, responder: "provider" }))
      setError(undefined)
    },
    providerError: error?.task === "providers" ? error.reason : undefined,
    error: error?.task === "realtime" || error?.task === "providers" ? undefined : error?.reason,
    liveError: error?.task === "realtime" || error?.task === "devices" ? error.reason : undefined,
    conversation, clearConversation: () => setConversation(undefined),
    shortcutAvailable, shortcutDraft, clearShortcutDraft: () => setShortcutDraft(undefined),
  }
}
