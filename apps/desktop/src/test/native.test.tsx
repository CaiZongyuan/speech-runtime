import { readFileSync } from "node:fs"
import { act, render, screen, waitFor } from "@testing-library/react"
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
    "Microphone", "Speaker", "Recognition language", "Draft mode", "Speech language", "Start dictation", "Read draft aloud",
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
