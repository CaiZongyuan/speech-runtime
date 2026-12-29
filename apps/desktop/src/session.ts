import type { Observation, Trace } from "./trace"

type Draft = { text: string; revision: number; protected: boolean }
type Session = {
  trace?: Trace
  capture?: number
  cursor: number
  running: boolean
  draft: Draft
  undo: Draft[]
  redo: Draft[]
  submitted: boolean
}
export const initial: Session = {
  cursor: 0,
  running: false,
  draft: { text: "", revision: 0, protected: false },
  undo: [],
  redo: [],
  submitted: false,
}
export type Action =
  | { type: "open"; trace: Trace }
  | { type: "listen"; job: number }
  | { type: "append"; job: number; rows: Observation[]; name: string }
  | { type: "end"; job: number }
  | { type: "edit"; text: string }
  | { type: "tick"; trace: Trace; cursor: number }
  | { type: "play" | "pause" | "step" | "undo" | "redo" | "follow" | "submit" | "clear" }

export function observation(session: Session) {
  return session.trace?.rows[session.cursor - 1]
}

function latest(session: Session): Draft {
  const row = observation(session)
  if (!row || !("raw_text" in row)) return initial.draft
  const text = session.trace?.source === "capture" ? row.text ?? row.raw_text : row.raw_text
  return { text, revision: row.revision, protected: false }
}

function advance(session: Session): Session {
  if (!session.trace || session.cursor >= session.trace.rows.length) return session
  const cursor = session.cursor + 1
  const next = { ...session, cursor, running: session.running && cursor < session.trace.rows.length }
  if (!session.submitted && !session.draft.protected) next.draft = latest(next)
  return next
}

function remember(history: Draft[], draft: Draft) {
  return [...history.slice(-49), draft]
}

export function sessionReducer(state: Session, action: Action): Session {
  switch (action.type) {
    case "clear":
      return initial
    case "open":
      return advance({ ...initial, trace: action.trace, running: true })
    case "listen":
      return { ...initial, capture: action.job }
    case "append": {
      if (state.capture !== action.job) return state
      const rows = [...(state.trace?.rows ?? []), ...action.rows]
      const trace: Trace = { rows, source: "capture", name: action.name, peaks: new Map() }
      const next = { ...state, trace, cursor: rows.length }
      if (!state.submitted && !state.draft.protected) next.draft = latest(next)
      return next
    }
    case "end":
      return state.capture === action.job ? { ...state, capture: undefined } : state
    case "tick":
      if (!state.running || action.trace !== state.trace || action.cursor !== state.cursor) return state
      return advance(state)
    case "step":
      return advance({ ...state, running: false })
    case "pause":
      return { ...state, running: false }
    case "play":
      if (!state.trace) return state
      if (state.cursor === state.trace.rows.length) return advance({ ...state, cursor: 0, running: true })
      return { ...state, running: true }
  }
  if (state.submitted) return state
  switch (action.type) {
    case "submit":
      if (!state.draft.text.trim()) return state
      return { ...state, submitted: true, undo: [], redo: [] }
    case "edit":
    case "follow": {
      const draft =
        action.type === "edit" ? { ...state.draft, text: action.text, protected: true } : latest(state)
      return { ...state, draft, undo: remember(state.undo, state.draft), redo: [] }
    }
    case "undo":
    case "redo": {
      const history = state[action.type]
      const previous = history.at(-1)
      if (!previous) return state
      const other = action.type === "undo" ? "redo" : "undo"
      return {
        ...state,
        [action.type]: history.slice(0, -1),
        [other]: remember(state[other], state.draft),
        draft: previous.protected ? previous : latest(state),
      }
    }
  }
}
