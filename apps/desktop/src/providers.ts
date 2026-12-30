import { z } from "zod"

export const sources = { claude: "Claude Code", codex: "Codex", pi: "Pi" }
export const dialects = { chat: "Chat Completions", responses: "OpenAI Responses", messages: "Anthropic Messages" }
const source = z.enum(["claude", "codex", "pi"])
const protocol = z.enum(["chat", "responses", "messages", "unsupported"])
const id = z.string().min(1).max(256)
const provider = z.object({
  id: z.string().min(1).max(280),
  source,
  name: id,
  origin: z.string().max(4096),
  preferred: z.boolean(),
  api: protocol,
  default_model: id.nullable(),
  models: z.array(z.object({ id, label: id, api: protocol })).max(1024),
  problem: z.enum(["protocol", "credentials", "endpoint"]).nullable(),
})
export const catalogSchema = z.object({ providers: z.array(provider).max(64), warnings: z.array(source) })
export type Catalog = z.infer<typeof catalogSchema>
export type Provider = z.infer<typeof provider>
export type Selection = { provider: string; model: string }

const selectionKey = "speech.desktop.model.v1"
export function savedSelection(): Selection {
  try {
    const saved = JSON.parse(localStorage.getItem(selectionKey) ?? "null")
    if (typeof saved?.provider === "string" && typeof saved?.model === "string") return saved
  } catch {
    // WebView storage can be disabled.
  }
  return { provider: "", model: "" }
}

export function rememberSelection(selection: Selection) {
  try {
    localStorage.setItem(selectionKey, JSON.stringify({ provider: selection.provider, model: selection.model }))
    return true
  } catch {
    return false
  }
}

export function defaultSelection(provider: Provider): Selection {
  const model = provider.default_model ?? provider.models.find(m => m.api !== "unsupported")?.id ?? ""
  return { provider: provider.id, model }
}

export function reconcile(catalog: Catalog, previous: Selection): Selection {
  const selected = catalog.providers.find(p => p.id === previous.provider)
  if (selected) {
    if (!selected.models.length || selected.models.some(m => m.id === previous.model)) return previous
    return { provider: selected.id, model: "" }
  }
  if (previous.provider) return { provider: "", model: "" }
  const preferred = catalog.providers.find(p => p.preferred && !p.problem && p.default_model)
    ?? catalog.providers.find(p => !p.problem && p.models.length) ?? catalog.providers[0]
  return preferred ? defaultSelection(preferred) : previous
}

export function modelInfo(catalog: Catalog | undefined, selected: Selection) {
  const provider = catalog?.providers.find(p => p.id === selected.provider)
  const model = provider?.models.find(m => m.id === selected.model)
  const api = model?.api ?? provider?.api
  const problem = provider?.problem ?? (api === "unsupported" ? "protocol" : null)
  const ready = !!provider && !problem && !!selected.model.trim() && (!provider.models.length || !!model)
  return { provider, api, problem, ready }
}
