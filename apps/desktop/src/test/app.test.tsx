import { render, screen, waitFor } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { RouterProvider } from "@tanstack/react-router"
import { createAgent } from "@ui-sdk/react/agent"
import { expect, test } from "vitest"
import { makeRouter } from "../app"
import { preferenceKey } from "../i18n"

const agent = createAgent()
const button = (name: string) => screen.getByRole("button", { name })

async function start() {
  window.history.replaceState({}, "", "/")
  localStorage.setItem(preferenceKey, JSON.stringify({ locale: "en", pace: "slow" }))
  render(<RouterProvider router={makeRouter()} />)
  const draft = await screen.findByRole<HTMLTextAreaElement>("textbox", { name: "Draft" })
  const user = userEvent.setup({ pointerEventsCheck: 0 })
  return { draft, user }
}

test("ui-sdk exposes named controls and routes changes through the draft", async () => {
  const { draft, user } = await start()
  const controls = agent
    .snapshot()
    .filter((entry) => !entry.offPage && entry.component !== "more" && entry.component !== "closed")
  for (const entry of controls) expect(entry.label, entry.component).toBeTruthy()
  const names = controls.map((entry) => entry.label)
  expect(names).toEqual(expect.arrayContaining(["Draft", "Submit locally", "Replay pace", "Undo", "Redo"]))
  const result = await agent.act({ steps: [{ ref: "Draft", action: "setValue", args: ["React 19"] }] })
  expect(result.ok, result.error?.message).toBe(true)
  expect(draft.value).toBe("React 19")
  await user.click(button("Undo"))
  expect(draft.value).toBe("")
  await user.click(button("Redo"))
  await user.click(button("New session"))
  await user.click(button("Keep session"))
  expect(draft.value).toBe("React 19")
  await user.click(button("New session"))
  await user.click(button("Discard and continue"))
  expect(draft.value).toBe("")
})

test("local ASR snapshots update the meter and preserve edits through review and late final", async () => {
  const { draft, user } = await start()
  const rows = [
    { sequence: 1, revision: 1, type: "partial", raw_text: "React", stable_text: "", levels: [0.2, 0.4] },
    { sequence: 2, revision: 2, type: "commit", raw_text: "React today", stable_text: "React" },
    { sequence: 3, revision: 3, type: "replace", raw_text: "React now", stable_text: "React now" },
    { sequence: 4, revision: 3, type: "eou", raw_text: "React now", stable_text: "React now" },
    { sequence: 5, revision: 3, type: "final", raw_text: "React now", stable_text: "React now" },
  ]
  const input = document.querySelector<HTMLInputElement>('input[type="file"]')!
  const file = new File([rows.map((row) => JSON.stringify(row)).join("\n")], "asr.jsonl")
  await user.upload(input, file)
  await user.click(await screen.findByRole("button", { name: "Pause" }))
  expect(draft.value).toBe("React")
  expect(screen.getByRole("img", { name: "Recorded levels" }).children).toHaveLength(2)
  await user.type(draft, " 19")
  await user.click(button("Next event"))
  expect(draft.value).toBe("React 19")
  await user.click(button("Use latest transcript"))
  expect(draft.value).toBe("React today")
  await user.click(button("Undo"))
  await user.click(button("Submit locally"))
  await user.click(button("Next event"))
  expect(draft.value).toBe("React 19")
  expect(draft.readOnly).toBe(true)
  await user.click(screen.getByRole("link", { name: "View all" }))
  await screen.findByRole("heading", { name: "Live events" })
  await user.click(screen.getByRole("link", { name: "Settings" }))
  await user.click(await screen.findByText("繁體中文"))
  await waitFor(() => expect(document.documentElement.lang).toBe("zh-Hant"))
  await user.keyboard("{ArrowLeft}")
  await waitFor(() => expect(document.documentElement.lang).toBe("zh-Hans"))
  await user.click(screen.getByRole("link", { name: "听写" }))
  expect((await screen.findByRole<HTMLTextAreaElement>("textbox")).value).toBe("React 19")
  expect(JSON.stringify(localStorage)).not.toContain("React")
})

test("a file that finishes loading after a manual edit requires an explicit replacement", async () => {
  const { user, draft } = await start()
  let finish!: (buffer: ArrayBuffer) => void
  const read = new Promise<ArrayBuffer>((resolve) => {
    finish = resolve
  })
  const row = { sequence: 1, revision: 1, type: "final", raw_text: "SDK", stable_text: "SDK" }
  const file = new File([JSON.stringify(row)], "session.jsonl")
  Object.defineProperty(file, "arrayBuffer", { value: () => read })
  await user.upload(document.querySelector<HTMLInputElement>('input[type="file"]')!, file)
  await user.type(draft, "Edited")
  finish(new TextEncoder().encode(JSON.stringify(row)).buffer)
  await user.click(await screen.findByRole("button", { name: "Keep session" }))
  expect(draft.value).toBe("Edited")
})
