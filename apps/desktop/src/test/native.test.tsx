import { readFileSync } from "node:fs"
import { act, render, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { RouterProvider } from "@tanstack/react-router"
import { createAgent } from "@ui-sdk/react/agent"
import { expect, onTestFinished, test } from "vitest"
import { makeRouter } from "../app"
import { preferenceKey } from "../i18n"

const agent = createAgent()
const button = (name: string) => screen.getByRole<HTMLButtonElement>("button", { name })

type Command = { type: string; job?: number; language?: string; text?: string; terms?: object }
function respond(id: number, result: object) {
  const data = JSON.stringify({ version: 1, id, result })
  window.dispatchEvent(new MessageEvent("message", { data }))
}

async function setup(poll: (id: number, job: number) => void) {
  const actions: Command[] = []
  window.nsh = {
    postMessage(message) {
      const { command, id } = JSON.parse(message)
      expect(command.op).toBe("native")
      const action = command.action as Command
      actions.push(action)
      if (action.type === "poll") poll(id, action.job!)
      else if (action.type === "clean") respond(id, { text: "Rust" })
      else respond(id, { job: action.job ?? id })
    },
  }
  window.history.replaceState({}, "", "/")
  localStorage.setItem(preferenceKey, JSON.stringify({ locale: "en", pace: "slow" }))
  render(<RouterProvider router={makeRouter()} />)
  const draft = await screen.findByRole<HTMLTextAreaElement>("textbox", { name: "Draft" })
  const user = userEvent.setup({ pointerEventsCheck: 0 })
  expect(actions).toHaveLength(0)
  return { draft, user, actions }
}

const empty = { listening: false, done: false, jsonl: "", levels: [] }

const providerCatalog = {
  warnings: [],
  providers: ["claude", "codex", "pi"].map(source => ({
    id: source + ":shared", source, name: "Gateway", preferred: true, origin: "http://localhost:8100",
    api: source === "claude" ? "messages" : source === "codex" ? "responses" : "chat",
    problem: null, default_model: "small",
    models: [
      { id: "small", label: "Fast voice", api: "chat" },
      { id: "large", label: "Accurate", api: "responses" },
    ],
  })),
}

test("installed model settings keep sources separate and send only the selected provider and model", async () => {
  let inventory = true
  const { user, actions } = await setup((id, job) => {
    respond(id, inventory ? { ...empty, job, done: true, catalog: providerCatalog } : { ...empty, job, done: true, stopped: true })
    inventory = false
  })
  await user.click(screen.getByRole("link", { name: "Model settings" }))
  await user.click(await screen.findByRole("button", { name: "Codex · Gateway" }))
  expect(actions[0]).toEqual({ type: "providers" })
  expect(button("Claude Code · Gateway").getAttribute("aria-pressed")).toBe("false")
  expect(button("Codex · Gateway").getAttribute("aria-pressed")).toBe("true")
  const controls = agent.snapshot().filter(entry => !entry.offPage && entry.component !== "more" && entry.component !== "closed")
  for (const entry of controls) expect(entry.label, entry.component).toBeTruthy()
  expect(controls.map(entry => entry.label)).toEqual(expect.arrayContaining(["Refresh providers", "Model", "Use in Realtime"]))
  const chooser = screen.getByRole<HTMLInputElement>("combobox", { name: "Model" })
  expect(chooser.value).toBe("small")
  await user.clear(chooser)
  await user.type(chooser, "Accur")
  await user.click(await screen.findByRole("option", { name: /large/ }))
  await screen.findByText("OpenAI Responses")
  await user.click(button("Use in Realtime"))
  await screen.findByRole("heading", { name: "Realtime" })
  expect(actions.some(a => a.type === "realtime")).toBe(false)
  expect(screen.getByRole<HTMLInputElement>("combobox", { name: "Model" }).value).toBe("large")
  const voice = screen.getByRole("switch", { name: "Voice-first replies" })
  const history = screen.getByRole("switch", { name: "Include recent turns" })
  expect(voice.getAttribute("aria-checked")).toBe("true")
  expect(history.getAttribute("aria-checked")).toBe("false")
  voice.focus()
  await user.keyboard(" ")
  history.focus()
  await user.keyboard(" ")
  expect(voice.getAttribute("aria-checked")).toBe("false")
  expect(history.getAttribute("aria-checked")).toBe("true")
  await user.click(button("Start conversation"))
  await waitFor(() => expect(actions.find(a => a.type === "realtime")).toMatchObject({
    responder: "provider", provider: "codex:shared", model: "large", endpoint: "", reply: "", voice_mode: false, remember_turns: true,
  }))
  expect(JSON.stringify(localStorage)).not.toMatch(/8100|Accurate|Gateway/)
  expect(JSON.stringify(localStorage)).toContain("codex:shared")
})

test("provider refresh drops removed models and unavailable credentials prevent starting", async () => {
  let catalog: object = providerCatalog
  const { user, actions } = await setup((id, job) => respond(id, { ...empty, job, done: true, catalog }))
  await user.click(screen.getByRole("link", { name: "Realtime" }))
  await user.click(await screen.findByRole("combobox", { name: "Response mode" }))
  await user.click(await screen.findByRole("option", { name: "Configured provider" }))
  await screen.findByRole("combobox", { name: "Provider" })
  expect(button("Start conversation").disabled).toBe(false)
  await user.click(screen.getAllByRole("link", { name: "Model settings" })[0])
  await screen.findByRole("heading", { name: "Model settings" })
  const previous = providerCatalog.providers[0]
  catalog = { warnings: [], providers: [{ ...previous, models: previous.models.slice(1), default_model: "large" }] }
  await user.click(button("Refresh providers"))
  await waitFor(() => expect(screen.getByRole<HTMLInputElement>("combobox", { name: "Model" }).value).toBe(""))
  expect(button("Use in Realtime").disabled).toBe(true)
  catalog = { providers: [{ ...previous, problem: "credentials" }], warnings: [] }
  await user.click(button("Refresh providers"))
  await screen.findByText(/API key is missing/)
  expect(button("Use in Realtime").disabled).toBe(true)
  expect(actions.some(a => a.type === "realtime")).toBe(false)
})

const conversation = {
  phase: "speaking", elapsed_ms: 65010, turns: 2, interruptions: 1, first_pcm_ms: 75,
  input_levels: [0.35, 0.4], output_levels: [0.5],
  messages: [
    { id: 1, role: "user", text: "A private phrase", state: "final" },
    { id: 2, role: "assistant", text: "An earlier response", state: "interrupted" },
    { id: 3, role: "user", text: "Again", state: "final" },
    { id: 4, role: "assistant", text: "A new reply", state: "partial" },
  ],
}

const measured = {
  number: 1, status: "completed", elapsed_ms: 2230, endpoint: "recognizer",
  speech_ms: 1140, asr_ms: 375, endpoint_ms: 160,
  offsets: { worker: 5, output_ready: 90, request: 10, response_headers: 30, first_event: 33, first_reasoning: 49, first_text: 850, response_end: 1310,
    synthesis_end: 1500, first_render: 1175, playback_end: 2230 },
  first_segment_ms: 1030, first_pcm_ms: 1105, first_boundary: "Timeout", segments: 2,
  input: "Original turn", reply: "Model output", spoken: "Spoken text", failed_segment: null, fault: null, status_code: null,
  reasoning_tokens: 127, history: [{ user: "Prior request", assistant: "Fully played reply" }],
}
const diagnostics = {
  context: { mode: "provider", provider: "codex:local", origin: "http://localhost:1234", protocol: "OpenAI Responses",
    model: "voice-model", requested_effort: "low", instructions: "Reply in plain text.", language: "zh-Hans", speech_language: "zh", hotwords: ["PyTorch"] },
  asr_load_ms: 1250, tts_load_ms: 230,
  turns: [measured, { ...measured, number: 2, input: "Second turn", status: "interrupted", offsets: { worker: 3 }, reasoning_tokens: null, history: [] }],
}

test("monitor retains actual context and only counts measured portions of overlapping stages", async () => {
  const context = { ...diagnostics.context, tts_engine: "neutts", mili_voice: null }
  const { user } = await setup((id, job) => respond(id, {
    ...empty, job, done: true, realtime: { ...conversation, monitor: { ...diagnostics, context } },
  }))
  await user.click(screen.getByRole("link", { name: "Realtime" }))
  await user.click(await screen.findByRole("button", { name: "Start conversation" }))
  await screen.findByText("Conversation ended")
  await user.click(screen.getByRole("tab", { name: "Monitor" }))
  await screen.findByText("Second turn")
  expect(screen.getByText("NeuTTS Mini 1", { selector: "dd" })).toBeTruthy()
  expect(screen.queryByText("Mili voice")).toBeNull()
  expect(screen.getByText("Unknown")).toBeTruthy()
  expect(screen.queryByText("1335 ms")).toBeNull()
  await user.click(button("Previous turn"))
  for (const value of ["Detected", "127", "Low", "Native HTTP", "20 ms", "23 ms", "39 ms", "801 ms"]) expect(screen.getByText(value)).toBeTruthy()
  await user.click(screen.getByText(/Prior turns sent/))
  expect(screen.getByText("Fully played reply")).toBeTruthy()
  for (const text of ["Original turn", "Reply in plain text.", "Spoken text", "PyTorch", "1335 ms", "840 ms", "180 ms", "75 ms", "70 ms"]) {
    expect(screen.getByText(text)).toBeTruthy()
  }
  expect(JSON.stringify(localStorage)).not.toMatch(/voice-model|PyTorch|Original turn|Fully played reply/)
  await user.click(button("Next turn"))
  expect(screen.getByText("Second turn")).toBeTruthy()
})

test("monitor explains which synthesis segment failed and preserves the native code", async () => {
  const failed = { ...measured, status: "failed", fault: "tts_input", failed_segment: 2, status_code: 1 }
  const { user } = await setup((id, job) => respond(id, {
    ...empty, job, done: true, fault: "tts_input", realtime: { ...conversation, monitor: { ...diagnostics, turns: [failed] } },
  }))
  await user.click(screen.getByRole("link", { name: "Realtime" }))
  await user.click(await screen.findByRole("button", { name: "Start conversation" }))
  await screen.findByText(/Segment 2 · NeuTTS 1/)
  expect(screen.getByText(/rejected a segment/)).toBeTruthy()
  expect(screen.getByText("Spoken text")).toBeTruthy()
  expect(button("Start again").disabled).toBe(false)
})

test("realtime sends a Mandarin Mili voice and keeps the failed session's engine in the monitor", async () => {
  const context = { ...diagnostics.context, language: "zh-Hant", tts_engine: "mili", mili_voice: "luchuan" }
  const failed = { ...measured, status: "failed", fault: "mili", failed_segment: 1, status_code: 7 }
  const { user, actions } = await setup((id, job) => respond(id, {
    ...empty, job, done: true, fault: "mili", realtime: { ...conversation, monitor: { ...diagnostics, context, turns: [failed] } },
  }))
  await user.click(screen.getByRole("link", { name: "Realtime" }))
  await user.click(await screen.findByRole("radio", { name: "繁體中文" }))
  await user.click(screen.getByRole("radio", { name: "NeuTTS Mini 1" }))
  await user.keyboard("{ArrowRight}{Tab}{ArrowLeft}")
  expect(screen.getByRole("radio", { name: "Lu Chuan", checked: true })).toBe(document.activeElement)
  await user.click(button("Start conversation"))
  await screen.findByText(/Segment 1 · Mili-TTS 7/)
  expect(screen.getByRole("alert").textContent).toMatch(/could not synthesize speech/)
  expect(actions[0]).toEqual({
    type: "realtime", language: "zh-Hant", speech_language: "zh", tts_engine: "mili", mili_voice: "luchuan",
    device: null, output_device: null, terms: { dictionary: "", project: null },
    responder: "echo", reply: "", endpoint: "", model: "",
  })
  await user.click(screen.getByRole("tab", { name: "Session" }))
  await user.click(screen.getByRole("radio", { name: "NeuTTS Mini 1" }))
  await user.click(screen.getByRole("tab", { name: "Monitor" }))
  expect(screen.getByText("Mili-TTS", { selector: "dd" })).toBeTruthy()
  expect(screen.getByText("Lu Chuan", { selector: "dd" })).toBeTruthy()
})

test("realtime is opt-in, reports both channels and stops across routes without replacing the draft", async () => {
  let pending = { job: 0, id: 0 }
  const { user, draft, actions } = await setup((id, job) => {
    if (pending.job) pending = { job, id }
    else {
      pending.job = job
      respond(id, { ...empty, listening: true, job, realtime: conversation })
    }
  })
  await user.type(draft, "Preserve this")
  await user.click(screen.getByRole("link", { name: "Realtime" }))
  await screen.findByRole("heading", { name: "Realtime" })
  const labels = agent.snapshot().filter(entry => !entry.offPage && entry.component !== "more" && entry.component !== "closed")
  for (const entry of labels) expect(entry.label, entry.component).toBeTruthy()
  expect(labels.map(entry => entry.label)).toEqual(expect.arrayContaining([
    "Response mode", "Microphone", "Speaker", "Speech engine", "Speech language", "Recognition language", "Start conversation",
  ]))
  expect((await agent.act({ steps: [{ ref: "Start conversation", action: "press" }] })).ok).toBe(false)
  expect(actions).toHaveLength(0)
  await user.click(button("Start conversation"))
  await screen.findByText("An earlier response")
  expect(actions[0]).toEqual({
    type: "realtime", language: "zh-Hans", speech_language: "zh", device: null, output_device: null,
    terms: { dictionary: "", project: null }, responder: "echo", reply: "", endpoint: "", model: "",
  })
  expect(screen.getByText("Interrupted")).toBeTruthy()
  expect(screen.getByText("01:05")).toBeTruthy()
  expect(screen.getByText("75 ms")).toBeTruthy()
  for (const name of ["Microphone levels", "Speaker levels"]) {
    expect(screen.getByRole("img", { name }).querySelector('[data-signal="true"]')).toBeTruthy()
  }
  await user.click(screen.getByRole("link", { name: "Dictation" }))
  expect((await screen.findByRole<HTMLTextAreaElement>("textbox", { name: "Draft" })).value).toBe("Preserve this")
  expect(button("Start dictation").disabled).toBe(true)
  await user.click(button("End conversation"))
  await waitFor(() => expect(pending.id).toBeTruthy())
  expect(actions).toContainEqual({ type: "stop", job: pending.job })
  await act(async () => respond(pending.id, { ...empty, job: pending.job, done: true, stopped: true, realtime: conversation }))
  await user.click(screen.getByRole("link", { name: "Realtime" }))
  await screen.findByText("Conversation ended")
  await user.click(screen.getByRole("tab", { name: "Transcript" }))
  await user.click(button("Clear transcript"))
  expect(screen.queryByText("A private phrase")).toBeNull()
  expect(JSON.stringify(localStorage)).not.toMatch(/private|Again|reply/)
})

test("streaming requires a valid endpoint and model and omits the inactive fixed reply", async () => {
  const { user, actions } = await setup((id, job) => respond(id, { ...empty, job, done: true, fault: "responder" }))
  await user.click(screen.getByRole("link", { name: "Realtime" }))
  const choices = await screen.findByRole("combobox", { name: "Response mode" })
  await user.click(choices)
  await user.click(await screen.findByRole("option", { name: "Fixed reply" }))
  expect(button("Start conversation").disabled).toBe(true)
  await user.type(screen.getByRole("textbox", { name: "Reply text" }), "confidential")
  expect(button("Start conversation").disabled).toBe(false)
  await user.click(choices)
  await user.click(await screen.findByRole("option", { name: "Streaming model" }))
  const url = screen.getByRole("textbox", { name: "Chat completions URL" })
  await user.type(url, "http://example.org")
  await user.type(screen.getByRole("textbox", { name: "Model ID" }), "my-model")
  expect(button("Start conversation").disabled).toBe(true)
  expect(actions).toHaveLength(0)
  await user.clear(url)
  await user.type(url, "http://localhost:11434/v1/chat/completions")
  await user.click(button("Start conversation"))
  expect((await screen.findByRole("alert")).textContent).toMatch(/endpoint/)
  expect(actions[0]).toMatchObject({ responder: "http", model: "my-model", endpoint: "http://localhost:11434/v1/chat/completions", reply: "", voice_mode: true, remember_turns: false })
  expect(JSON.stringify(localStorage)).not.toMatch(/localhost|my-model|confidential/)
  expect(button("Start conversation").disabled).toBe(false)
})

test("realtime rejects stale snapshots and clears the worker on pagehide", async () => {
  let pending = { job: 0, id: 0 }
  const { user, actions } = await setup((id, job) => { pending = { job, id } })
  await user.click(screen.getByRole("link", { name: "Realtime" }))
  await user.click(await screen.findByRole("button", { name: "Start conversation" }))
  await waitFor(() => expect(pending.job).toBeTruthy())
  await act(async () => window.dispatchEvent(new Event("pagehide")))
  await act(async () => respond(pending.id, { ...empty, job: pending.job, realtime: conversation }))
  expect(actions).toContainEqual({ type: "cancel", job: pending.job })
  expect(screen.queryByText("A private phrase")).toBeNull()
  expect(button("Start conversation").disabled).toBe(false)
})
const [partial, ...ending] = readFileSync("src/test/recognition-v1.jsonl", "utf8").trim().split(/\r?\n/)

function withShortcutFeature() {
  const meta = document.createElement("meta")
  meta.name = "speech-push-to-talk"
  meta.content = "1"
  document.head.append(meta)
  onTestFinished(() => meta.remove())
}

test("global dictation requires explicit opt-in and keeps uncertain output separate until an undoable append", async () => {
  withShortcutFeature()
  const { user, draft, actions } = await setup((id, job) => {
    respond(id, { ...empty, job, done: true, draft: " clean final" })
  })
  await user.type(draft, "Manual")
  await user.click(screen.getByRole("link", { name: "Settings" }))
  await user.click(await screen.findByRole("radio", { name: "Shift + F7" }))
  expect(actions).toHaveLength(0)
  expect((await agent.act({ steps: [{ ref: "Enable global shortcut", action: "press" }] })).ok).toBe(false)
  expect(actions).toHaveLength(0)
  await user.click(button("Enable global shortcut"))
  const saved = await screen.findByRole<HTMLTextAreaElement>("textbox", { name: "Shortcut draft" })
  expect(saved.value).toBe(" clean final")
  expect(button("Enable global shortcut").disabled).toBe(true)
  expect(actions.filter((a) => a.type === "shortcut")).toEqual([
    { type: "shortcut", device: null, language: "zh-Hans", key: "F7", terms: { dictionary: "", project: null } },
  ])
  await user.click(screen.getByRole("link", { name: "Dictation" }))
  const editor = await screen.findByRole<HTMLTextAreaElement>("textbox", { name: "Draft" })
  expect(editor.value).toBe("Manual")
  await user.click(button("Append to draft"))
  expect(editor.value).toBe("Manual clean final")
  await user.click(button("Undo"))
  expect(editor.value).toBe("Manual")
  expect(JSON.stringify(localStorage)).not.toMatch(/F7|clean final/)
})

test("disarming and pagehide invalidate the armed job and ignore stale output", async () => {
  withShortcutFeature()
  let next = { id: 0, job: 0 }
  const { user, actions } = await setup((id, job) => { next = { id, job } })
  await user.click(screen.getByRole("link", { name: "Settings" }))
  await user.click(await screen.findByRole("button", { name: "Enable global shortcut" }))
  await waitFor(() => expect(next.job).toBeTruthy())
  await user.click(screen.getByRole("link", { name: "Dictation" }))
  await user.click(button("Disable shortcut"))
  expect(actions).toContainEqual({ type: "stop", job: next.job })
  await act(async () => window.dispatchEvent(new Event("pagehide")))
  expect(actions).toContainEqual({ type: "cancel", job: next.job })
  await act(async () => respond(next.id, { ...empty, job: next.job, done: true, draft: "late" }))
  expect(screen.queryByRole("textbox", { name: "Shortcut draft" })).toBeNull()
})

test("one explicit capture streams levels, keeps edits on finish and stays controllable across routes", async () => {
  let next = { id: 0, job: 0 }
  let first = true
  const { draft, user, actions } = await setup((id, job) => {
    if (first) {
      first = false
      respond(id, { ...empty, job, done: true, devices: [{ input: true, output: false, name: "USB microphone" }] })
    } else if (!next.job) {
      next.job = job
      respond(id, { ...empty, job, listening: true, jsonl: partial, levels: [0.2, 0.75] })
    } else next = { id, job }
  })
  const controls = agent.snapshot().filter((entry) => !entry.offPage && entry.component !== "more" && entry.component !== "closed")
  for (const entry of controls) expect(entry.label, entry.component).toBeTruthy()
  expect(controls.map((entry) => entry.label)).toEqual(expect.arrayContaining([
    "Microphone", "Speaker", "Recognition language", "Draft mode", "Speech engine", "Speech language", "Start dictation", "Read draft aloud",
  ]))
  expect((await agent.act({ steps: [{ ref: "Start dictation", action: "press" }] })).ok).toBe(false)
  expect(actions).toHaveLength(0)
  await user.click(button("Refresh audio devices"))
  const input = await screen.findByRole("combobox", { name: "Microphone" })
  await user.click(input)
  await user.click(await screen.findByRole("option", { name: "USB microphone" }))
  await user.click(screen.getByRole("radio", { name: "繁體中文" }))
  await user.keyboard("{ArrowRight}")
  await waitFor(() => expect(JSON.parse(localStorage.getItem(preferenceKey)!).recognition).toBe("en"))
  await user.click(button("Start dictation"))
  await waitFor(() => expect(draft.value).toBe("Rust"))
  expect(screen.getByRole("img", { name: "Microphone levels" }).children).toHaveLength(2)
  expect(actions.filter((a) => a.type === "capture")).toEqual([
    { type: "capture", device: 0, language: "en", clean: true, terms: { dictionary: "", project: null } },
  ])
  expect(button("Start dictation").disabled).toBe(true)
  await user.type(draft, " 19")
  await user.click(button("Submit locally"))
  await user.click(screen.getByRole("link", { name: "View all" }))
  await screen.findByRole("heading", { name: "Live events" })
  await user.click(button("Stop dictation"))
  await waitFor(() => expect(next.id).toBeTruthy())
  expect(actions).toContainEqual({ type: "stop", job: next.job })
  await act(async () => respond(next.id, { ...empty, job: next.job, done: true, jsonl: ending.join("\n") }))
  await screen.findByText("final")
  await user.click(screen.getByRole("link", { name: "Dictation" }))
  expect((await screen.findByRole<HTMLTextAreaElement>("textbox", { name: "Draft" })).value).toBe("Rust 19")
  expect(screen.getByText("New")).toBeTruthy()
  expect(JSON.stringify(localStorage)).not.toContain("Rust")
})

test("scoped cleanup requires acceptance and speech reads the chosen draft snapshot until stopped", async () => {
  let next = { id: 0, job: 0 }
  const { user, draft, actions } = await setup((id, job) => {
    if (!next.job) {
      next.job = job
      respond(id, { ...empty, job, submitted: 240 })
    } else next = { id, job }
  })
  await user.type(draft, "rust")
  await user.click(screen.getByRole("link", { name: "Settings" }))
  await screen.findByRole("textbox", { name: "Dictionary JSON" })
  expect(screen.queryByRole("button", { name: "Enable global shortcut" })).toBeNull()
  const dictionary = JSON.stringify({ entries: [{ preferred: "Rust", aliases: ["rust"], project: "sdk" }] })
  const result = await agent.act({ steps: [
    { ref: "Dictionary JSON", action: "setValue", args: [dictionary] },
    { ref: "Active project", action: "setValue", args: ["sdk"] },
  ] })
  expect(result.ok, result.error?.message).toBe(true)
  await user.click(screen.getByRole("link", { name: "Dictation" }))
  const editor = await screen.findByRole<HTMLTextAreaElement>("textbox", { name: "Draft" })
  await user.click(button("Preview cleanup"))
  expect(editor.value).toBe("rust")
  await user.click(button("Apply cleanup"))
  expect(editor.value).toBe("Rust")
  await user.click(button("Read draft aloud"))
  expect(actions.find((a) => a.type === "speak")).toEqual({
    type: "speak", text: "Rust", language: "zh", device: null, terms: { dictionary, project: "sdk" },
  })
  await user.type(editor, "!")
  await user.click(button("Stop playback"))
  await waitFor(() => expect(next.id).toBeTruthy())
  await act(async () => respond(next.id, { ...empty, job: next.job, done: true, submitted: 240, stopped: true }))
  expect(actions).toContainEqual({ type: "stop", job: next.job })
  expect(editor.value).toBe("Rust!")
  expect(JSON.stringify(localStorage)).not.toContain("sdk")
})

test("draft playback fixes Mili to Chinese and restores the previous NeuTTS language", async () => {
  let first = true
  const { user, draft, actions } = await setup((id, job) => {
    respond(id, { ...empty, job, done: true, fault: first ? "mili_model" : undefined })
    first = false
  })
  const language = () => within(screen.getByRole("radiogroup", { name: "Speech language" }))
  await user.type(draft, "你好")
  await user.click(language().getByRole("radio", { name: "English" }))
  for (const [ref, initial, label] of [["Speech engine", "neutts", "Mili-TTS"], ["Mili voice", "suqing", "Lin Xi"]]) {
    const control = agent.snapshot().find(entry => !entry.offPage && entry.label === ref)
    expect(control?.value).toBe(initial)
    const item = control?.items?.find(item => item.label === label)
    expect(item).toBeDefined()
    const result = await agent.act({ steps: [{ ref, action: "setValue", args: [item!.label] }] })
    expect(result.ok, result.error?.message).toBe(true)
  }
  expect(screen.queryByRole("radiogroup", { name: "Speech language" })).toBeNull()
  expect(screen.getByText("Chinese only")).toBeTruthy()
  expect(screen.getByRole("radio", { name: "Lin Xi", checked: true })).toBeTruthy()
  await user.click(button("Read draft aloud"))
  const speak = { type: "speak", text: "你好", device: null, terms: { dictionary: "", project: null } }
  expect(actions[0]).toEqual({ ...speak, language: "zh", tts_engine: "mili", mili_voice: "linxi" })
  expect((await screen.findByRole("alert")).textContent).toMatch(/Install or verify.*Mili-TTS/)
  expect(draft.value).toBe("你好")
  await user.click(screen.getByRole("radio", { name: "NeuTTS Mini 1" }))
  expect(language().getByRole("radio", { name: "English", checked: true })).toBeTruthy()
  await user.click(button("Read draft aloud"))
  await user.click(language().getByRole("radio", { name: "Chinese" }))
  await user.click(button("Read draft aloud"))
  expect(actions.filter(action => action.type === "speak").slice(1)).toEqual([
    { ...speak, language: "en" }, { ...speak, language: "zh" },
  ])
})

test("pagehide cancels a pending worker and drops a late response", async () => {
  let pending = { id: 0, job: 0 }
  const { user, draft, actions } = await setup((id, job) => { pending = { id, job } })
  await user.click(button("Start dictation"))
  await waitFor(() => expect(pending.job).toBeTruthy())
  await act(async () => window.dispatchEvent(new Event("pagehide")))
  expect(actions).toContainEqual({ type: "cancel", job: pending.job })
  await act(async () => respond(pending.id, {
    ...empty, job: pending.job, jsonl: JSON.stringify({ ...JSON.parse(partial), language: "zh-Hans" }),
  }))
  expect(draft.value).toBe("")
  expect(button("Start dictation").disabled).toBe(false)
})

test("an engine setup failure leaves the confirmed draft in place", async () => {
  const { user, draft } = await setup((id, job) => respond(id, { ...empty, job, done: true, fault: "asr_model" }))
  await user.type(draft, "Keep this")
  await user.click(button("Start dictation"))
  await user.click(button("Discard and continue"))
  expect((await screen.findByRole("alert")).textContent).toMatch(/TinyASR/)
  expect(draft.value).toBe("Keep this")
})
