import { createContext, useContext, useEffect, useReducer, useState } from "react"
import {
  createRootRoute,
  createRoute,
  createRouter,
  Link,
  Outlet,
  useNavigate,
  useRouterState,
} from "@tanstack/react-router"
import { FileInput, FileInputDropzone, FileInputTrigger } from "@ui-sdk/react/file-input"
import { SegmentedControl, SegmentedControlItem } from "@ui-sdk/react/segmented-control"
import {
  AlertDialog,
  AlertDialogBackdrop,
  AlertDialogClose,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogTitle,
} from "@ui-sdk/react/alert-dialog"
import {
  Activity,
  ArrowUpRight,
  AudioLines,
  Boxes,
  Braces,
  Check,
  ChevronLeft,
  ChevronRight,
  Copy,
  FileJson,
  FileText,
  Keyboard,
  Languages,
  LockKeyhole,
  Pause,
  Play,
  Plus,
  Redo2,
  RotateCcw,
  Settings,
  ShieldCheck,
  StepForward,
  Terminal,
  Undo2,
  Upload,
} from "lucide-react"
import { Button, buttonVariants } from "./components/ui/button"
import { Textarea } from "./components/ui/textarea"
import { intervals, labels, languages, preferenceKey, preferences, type Pace } from "./i18n"
import { initial, observation, sessionReducer } from "./session"
import { useNative } from "./native"
import { Realtime } from "./realtime"
import { ModelSettings } from "./model-settings"
import { DictionarySettings, ShortcutSettings, ShortcutStatus, SpeechControls, Stop } from "./speech-controls"
import {
  eventName,
  InvalidTrace,
  maxBytes,
  openTrace,
  renderedFrames,
  runScheduler,
  type Trace,
} from "./trace"

function useSession() {
  const [session, dispatch] = useReducer(sessionReducer, initial)
  const [prefs, setPrefs] = useState(preferences)
  const native = useNative(dispatch, prefs.recognition)
  const [storageError, setStorageError] = useState(false)
  const { trace, cursor, running } = session
  useEffect(() => {
    if (!trace || !running) return
    const timer = setTimeout(() => dispatch({ type: "tick", trace, cursor }), intervals[prefs.pace])
    return () => clearTimeout(timer)
  }, [trace, cursor, running, prefs.pace])
  useEffect(() => {
    document.documentElement.lang = prefs.locale
    try {
      localStorage.setItem(preferenceKey, JSON.stringify(prefs))
    } catch {
      setStorageError(true)
    }
  }, [prefs])
  return { session, dispatch, prefs, setPrefs, storageError, native, t: labels[prefs.locale] }
}
const Studio = createContext<ReturnType<typeof useSession> | null>(null)
function useStudio() {
  return useContext(Studio)!
}

function App() {
  const studio = useSession()
  const { t, session, native } = studio
  const path = useRouterState({ select: (state) => state.location.pathname })
  const live = path === "/realtime"
  const standalone = path === "/settings" || path === "/models"
  const showStop = native.operation && !["devices", "providers"].includes(native.operation.type) && !(live && native.operation.type === "realtime")
  return (
    <Studio.Provider value={studio}>
      <div className="studio">
        <header className="sidebar">
          <div className="brand" title="Speech Runtime">
            <div className="brand-mark" aria-hidden="true"><i /><i /><i /><i /><i /></div>
            <span>Speech Runtime</span>
          </div>
          <nav>
            <Link to="/realtime" aria-label={t.live.title} title={t.live.title}>
              <AudioLines /><span>{t.live.title}</span>
              {native.operation?.type === "realtime" && <i className="active-dot" />}
            </Link>
            <Link to="/" activeOptions={{ exact: true }} aria-label={t.dictation} title={t.dictation}>
              <FileText /><span>{t.dictation}</span>
            </Link>
            <Link to="/models" aria-label={t.models.title} title={t.models.title}>
              <Boxes /><span>{t.models.title}</span>
            </Link>
            <Link to="/developer/events" aria-label={t.events} title={t.events}>
              <Activity /><span>{t.events}</span>
              {session.cursor > 0 && <small>{session.cursor}</small>}
            </Link>
          </nav>
          <Link to="/settings" aria-label={t.settings} title={t.settings} className="settings-link">
            <Settings /><span>{t.settings}</span>
          </Link>
          <div className="host" title={window.nsh ? t.local + " SDK" : t.web}>
            <i className="active-dot" /><span>{window.nsh ? t.local + " SDK" : t.web}</span>
          </div>
        </header>
        <div className="surface">
          {showStop && (
            <div className="global-controls">
              <AudioLines />
              {native.operation?.type === "realtime" && <Link to="/realtime">{t.live.title}</Link>}
              <Stop native={native} t={t} />
            </div>
          )}
          <main className={standalone ? "preferences" : live ? "workspace realtime" : "workspace"}>
            <Outlet />
            {!live && !standalone && <Source />}
          </main>
        </div>
      </div>
    </Studio.Provider>
  )
}

function Models() {
  const { native, t } = useStudio()
  return <ModelSettings native={native} t={t} />
}

function Conversation() {
  const { native, t, prefs, setPrefs } = useStudio()
  return <Realtime native={native} t={t} recognition={prefs.recognition}
    setRecognition={(recognition) => setPrefs({ ...prefs, recognition })} />
}

function Source() {
  const { t, session, dispatch, native, prefs, setPrefs } = useStudio()
  const { trace, cursor, draft, submitted } = session
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState<InvalidTrace | "bridge" | null>(null)
  const [pending, setPending] = useState<Trace | "clear" | "capture" | null>(null)
  const disabled = loading || !!native.operation
  const navigate = useNavigate()
  const path = useRouterState({ select: (state) => state.location.pathname })
  const recent = trace?.rows.slice(Math.max(0, cursor - 4), cursor).reverse()

  function apply(next: Trace | "clear" | "capture") {
    setError(null)
    if (next === "capture") {
      void native.run("capture")
    } else if (next === "clear") {
      dispatch({ type: "clear" })
    } else {
      dispatch({ type: "open", trace: next })
      void navigate({ to: "input" in next.rows[0] ? "/developer/events" : "/" })
    }
  }
  // Recheck the draft after file I/O in case editing or submission raced the read.
  const needsReview = draft.protected || submitted
  useEffect(() => {
    if (pending && !needsReview) {
      apply(pending)
      setPending(null)
    }
  }, [pending, needsReview])

  async function load(file?: File) {
    if (disabled) return
    setError(null)
    setLoading(true)
    try {
      setPending(file ? await openTrace(file) : await runScheduler("cancellation-v1.jsonl"))
    } catch (reason) {
      setError(reason instanceof InvalidTrace ? reason : "bridge")
    } finally {
      setLoading(false)
    }
  }

  return (
    <aside className="source-panel">
      <ShortcutDraft />
      {window.nsh && path === "/" && (
        <SpeechControls
          native={native}
          t={t}
          loading={loading}
          recognition={prefs.recognition}
          setRecognition={(recognition) => setPrefs({ ...prefs, recognition })}
          start={() => setPending("capture")}
          draft={draft.text}
        />
      )}
      <div className="line source-heading">
        {path === "/" && window.nsh ? (
          <Link to="/developer/events" aria-label={t.view} title={t.view} className="recent-link">
            <Activity />{t.recent}<ArrowUpRight />
          </Link>
        ) : <h2>{t.source}</h2>}
        {(trace || draft.text || draft.protected) && (
          <Button variant="ghost" size="sm" disabled={disabled} onClick={() => setPending("clear")}>
            <Plus />
            {t.fresh}
          </Button>
        )}
      </div>
      {(path !== "/" || !window.nsh) && <FileInput
        value={[]}
        accept=".jsonl,.ndjson"
        disabled={disabled}
        aria-label={t.source}
        maxSize={maxBytes}
        onReject={() => setError(new InvalidTrace())}
        onValueChange={(files) => {
          if (files[0]) void load(files[0])
        }}
      >
        <FileInputDropzone className="dropzone">
          <FileJson size={23} strokeWidth={1.5} />
          <FileInputTrigger className={buttonVariants({ variant: trace || window.nsh ? "outline" : "default" })}>
            <Upload />
            {loading ? t.loading : t.open}
          </FileInputTrigger>
          <span>{t.drop}</span>
        </FileInputDropzone>
      </FileInput>}
      {window.nsh && path !== "/" && (
        <Button variant="outline" disabled={disabled} onClick={() => load()}>
          <Terminal />
          {t.sample}
        </Button>
      )}
      {error && (
        <p role="alert">
          {error === "bridge" ? t.bridge : t.invalid + (error.line ? " " + t.line + " " + error.line : "")}
        </p>
      )}
      {trace && path !== "/" && (
        <div className="source-info">
          <small>{trace.source === "sample" ? t.synthetic : t[trace.source]}</small>
          <span>{trace.name}</span>
          {"input" in trace.rows[0] && (
            <div className="line">
              <small>{t.frames}</small>
              <strong>{renderedFrames(trace.rows.slice(0, cursor))}</strong>
            </div>
          )}
        </div>
      )}
      {(path !== "/" || !window.nsh || trace) && <PaceControl />}
      {path === "/" && (!window.nsh || recent?.length) ? (
        <section className="recent">
          {!window.nsh && <div className="line">
            <h2>{t.recent}</h2>
            <Link to="/developer/events">
              {t.view}
              <ArrowUpRight />
            </Link>
          </div>}
          {recent?.map((row) => (
              <div className="event-preview" key={row.sequence}>
                <small>#{row.sequence}</small>
                <code>{eventName(row)}</code>
              </div>
          ))}
        </section>
      ) : null}
      <AlertDialog
        open={pending !== null && needsReview}
        onOpenChange={(open, details) => {
          if (!open) {
            if (pending && details.returnValue === "confirm") apply(pending)
            setPending(null)
          }
        }}
      >
        <AlertDialogBackdrop className="backdrop" />
        <AlertDialogContent className="confirm">
          <AlertDialogTitle>{t.discard}</AlertDialogTitle>
          <AlertDialogDescription>{t.warning}</AlertDialogDescription>
          <div className="flex flex-wrap justify-end gap-2">
            <AlertDialogClose className={buttonVariants({ variant: "outline" })}>{t.cancel}</AlertDialogClose>
            <AlertDialogClose className={buttonVariants()} value="confirm" data-agent-confirm={t.warning}>
              {t.replace}
            </AlertDialogClose>
          </div>
        </AlertDialogContent>
      </AlertDialog>
    </aside>
  )
}

function PaceControl() {
  const { prefs, setPrefs, t } = useStudio()
  return (
    <section className="pace">
      <div className="line">
        <h2>{t.pace}</h2>
        <small>{intervals[prefs.pace]} ms</small>
      </div>
      <SegmentedControl
        aria-label={t.pace}
        value={prefs.pace}
        onValueChange={(value) => {
          if (value && Object.hasOwn(intervals, value)) setPrefs({ ...prefs, pace: value as Pace })
        }}
      >
        {(["slow", "normal", "fast"] as const).map((pace) => (
          <SegmentedControlItem key={pace} value={pace}>
            {t[pace]}
          </SegmentedControlItem>
        ))}
      </SegmentedControl>
    </section>
  )
}

function ShortcutDraft() {
  const { native, session, dispatch, t } = useStudio()
  const text = native.shortcutDraft
  if (!text) return null
  return (
    <section className="shortcut">
      <h2>{t.shortcutDraft}</h2>
      <p role="status">{t.reviewShortcut}</p>
      <Textarea readOnly aria-label={t.shortcutDraft} value={text} spellCheck={false} />
      <div className="line">
        <Button size="sm" variant="outline" onClick={native.clearShortcutDraft}>{t.dismissShortcut}</Button>
        <Button size="sm" disabled={session.submitted || !!native.operation} onClick={() => {
          dispatch({ type: "edit", text: session.draft.text + text })
          native.clearShortcutDraft()
        }}>{t.appendShortcut}</Button>
      </div>
    </section>
  )
}

function Preferences() {
  const { t, prefs, setPrefs, storageError, native } = useStudio()
  return (
    <section className="preferences-body">
      <h1>{t.settings}</h1>
      <section className="settings-group">
        <h2><Languages />{t.language}</h2>
        <SegmentedControl
          aria-label={t.language}
          value={prefs.locale}
          onValueChange={(locale) => {
            if (locale === "en" || locale === "zh-Hans" || locale === "zh-Hant") setPrefs({ ...prefs, locale })
          }}
        >
          {Object.entries(languages).map(([locale, label]) => (
            <SegmentedControlItem key={locale} value={locale} lang={locale}>
              {label}
            </SegmentedControlItem>
          ))}
        </SegmentedControl>
        <PaceControl />
        <p>{t.paceHint}</p>
      </section>
      {window.nsh && <>
        {(native.shortcutAvailable || native.shortcutDraft) && <section className="settings-group">
          <ShortcutSettings native={native} t={t} />
          <ShortcutDraft />
        </section>}
        <section className="settings-group">
          <h2><Braces />{t.live.tools}</h2>
          <DictionarySettings native={native} t={t} />
        </section>
      </>}
      <section className="settings-group">
        <h2><ShieldCheck />{t.privacy}</h2>
        <p>{t.privacyHint}</p>
        {storageError && <p role="alert">{t.missing}</p>}
      </section>
    </section>
  )
}

function Transport() {
  const { session, t, dispatch, native } = useStudio()
  const { trace, running, cursor } = session
  const { operation, levels, submitted } = native
  if (operation?.type === "realtime") return null
  if (operation?.type === "shortcut") {
    return <footer><ShortcutStatus native={native} t={t} /></footer>
  }
  if (operation && operation.type !== "devices" && operation.type !== "providers") {
    const capture = operation.type === "capture"
    const ready = capture ? operation.listening : !!submitted
    return (
      <footer>
        {capture ? (
          <div className="wave" aria-label={t.currentLevel} role="img">
            {levels.map(({ value, id }) => (
              <i key={id} style={{ height: Math.max(2, value * 38) }} />
            ))}
          </div>
        ) : (
          <small className="flex-1">{t.submittedFrames} · {submitted ?? 0}</small>
        )}
        <div role="status" className="position">
          <strong>{operation.stopping ? t.stopping : !ready ? t.preparing : capture ? t.listening : t.speaking}</strong>
        </div>
      </footer>
    )
  }
  if (!trace) return null
  const done = cursor === trace.rows.length
  const status = running ? t.running : done ? t.done : t.paused
  const label = running ? t.pause : done ? t.replay : t.play
  const peaks: { id: string; value: number }[] = []
  for (let i = cursor - 1; trace && i >= 0 && peaks.length < 96; i--) {
    const sequence = trace.rows[i].sequence
    const levels = trace.peaks.get(sequence)
    if (levels) {
      for (let j = levels.length - 1; j >= 0 && peaks.length < 96; j--) {
        peaks.push({ id: sequence + "." + j, value: levels[j] })
      }
    }
  }
  return (
    <footer>
      <Button
        size="icon"
        className="size-10 rounded-full"
        aria-label={label}
        title={label}
        onClick={() => dispatch({ type: running ? "pause" : "play" })}
      >
        {running ? <Pause fill="currentColor" /> : done ? <RotateCcw /> : <Play fill="currentColor" />}
      </Button>
      <Button
        variant="ghost"
        size="icon"
        disabled={done}
        aria-label={t.next}
        title={t.next}
        onClick={() => dispatch({ type: "step" })}
      >
        <StepForward />
      </Button>
      <div className="wave" aria-label={peaks.length ? t.level : t.noLevel} role="img">
        {peaks.length ? (
          peaks.reverse().map((peak) => <i key={peak.id} style={{ height: Math.max(2, peak.value * 38) }} />)
        ) : (
          <span>{t.noLevel}</span>
        )}
      </div>
      <div className="position">
        <strong>{status}</strong>
        {trace && (
          <small>
            {cursor} / {trace.rows.length}
          </small>
        )}
      </div>
    </footer>
  )
}

function Dictation() {
  const { session, dispatch, t, native } = useStudio()
  const { draft, submitted, undo, redo } = session
  const starting = native.operation?.type === "capture" && !native.operation.listening
  const row = observation(session)
  const asr = row && "type" in row ? row : undefined
  const [copyStatus, setCopyStatus] = useState<"copied" | "copyError" | null>(null)
  const [preview, setPreview] = useState<{ source: typeof draft; text: string }>()
  async function previewClean() {
    setPreview(undefined)
    const text = await native.clean(draft.text)
    if (text !== undefined) setPreview({ source: draft, text })
  }
  useEffect(() => {
    if (copyStatus) {
      const timer = setTimeout(() => setCopyStatus(null), 2400)
      return () => clearTimeout(timer)
    }
  }, [copyStatus])
  async function copy() {
    try {
      await navigator.clipboard.writeText(draft.text)
      setCopyStatus("copied")
    } catch {
      setCopyStatus("copyError")
    }
  }
  return (
    <article>
      <div className="document">
        <div className="line">
          <h1>{t.dictation}</h1>
          <div className="flex gap-1">
            <Button
              variant="ghost"
              size="icon"
              title={t.undo}
              aria-label={t.undo}
              disabled={starting || !undo.length}
              onClick={() => dispatch({ type: "undo" })}
            >
              <Undo2 />
            </Button>
            <Button
              variant="ghost"
              size="icon"
              title={t.redo}
              aria-label={t.redo}
              disabled={starting || !redo.length}
              onClick={() => dispatch({ type: "redo" })}
            >
              <Redo2 />
            </Button>
            <Button
              variant="ghost"
              size="icon"
              title={t.copy}
              aria-label={t.copy}
              disabled={!draft.text}
              onClick={copy}
            >
              {copyStatus === "copied" ? <Check /> : <Copy />}
            </Button>
          </div>
        </div>
        {copyStatus && <p role="status">{t[copyStatus]}</p>}
        <section className="raw">
          <div className="line">
            <h2>
              <AudioLines />{t.raw}
              {asr && (
                <small>
                  {t.revision} {asr.revision}
                </small>
              )}
            </h2>
            <div className="legend">
              <span>{t.stable}</span>
              <span>{t.provisional}</span>
            </div>
          </div>
          <div className="transcript" aria-live="polite">
            {asr ? (
              <>
                {asr.stable_text}
                <em>{asr.raw_text.slice(asr.stable_text.length)}</em>
              </>
            ) : (
              <p>{native.operation?.listening ? t.listening : t.waiting}</p>
            )}
          </div>
        </section>
        {asr?.cleanup_fallback && <p role="alert">{t.fallback}</p>}
        <div className="line draft-head">
          <h2>
            <Keyboard />{t.draft}
            {(submitted || draft.protected) && (
              <small>
                <LockKeyhole />
                {submitted ? t.submitted : t.protect}
                {draft.revision > 0 && " · r" + draft.revision}
              </small>
            )}
          </h2>
          {asr && draft.protected && !submitted && !starting && (
            <Button variant="outline" size="sm" onClick={() => dispatch({ type: "follow" })}>
              {t.follow}
            </Button>
          )}
        </div>
        <Textarea
          aria-label={t.draft}
          placeholder={t.typeHere}
          readOnly={submitted || starting}
          value={draft.text}
          spellCheck={false}
          autoComplete="off"
          onValueChange={(text) => dispatch({ type: "edit", text })}
        />
        {preview?.source === draft && !submitted && !native.operation && (
          <section className="raw">
            <div className="line">
              <h2>{t.clean}</h2>
              {preview.text !== draft.text && (
                <Button size="sm" onClick={() => dispatch({ type: "edit", text: preview.text })}>{t.apply}</Button>
              )}
            </div>
            <div className="transcript">{preview.text === draft.text ? t.unchanged : preview.text}</div>
          </section>
        )}
        <div className="line actions">
          <small>
            {Array.from(draft.text).length} {t.characters}
          </small>
          {window.nsh && !submitted && (
            <Button variant="outline" className="ml-auto" disabled={!!native.operation || !draft.text.trim()} onClick={previewClean}>
              {t.preview}
            </Button>
          )}
          {submitted ? (
            <p role="status">{t.submittedHint}</p>
          ) : (
            <Button disabled={starting || !draft.text.trim()} onClick={() => dispatch({ type: "submit" })}>
              <Check />
              {t.submit}
            </Button>
          )}
        </div>
      </div>
      <Transport />
    </article>
  )
}

function Events() {
  const {
    session: { trace, cursor },
    t,
  } = useStudio()
  const [page, setPage] = useState(0)
  const size = 40
  const offset = Math.min(page, Math.max(0, Math.ceil(cursor / size) - 1)) * size
  const rows = trace?.rows.slice(Math.max(0, cursor - offset - size), cursor - offset).reverse()
  return (
    <article>
      <section className="document event-document">
        <div className="line">
          <h1>{t.events}</h1>
          {cursor > size && (
            <div className="flex gap-1">
              <Button
                variant="ghost"
                size="icon"
                aria-label={t.previous}
                disabled={!offset}
                onClick={() => setPage(page - 1)}
              >
                <ChevronLeft />
              </Button>
              <Button
                variant="ghost"
                size="icon"
                aria-label={t.older}
                disabled={offset + size >= cursor}
                onClick={() => setPage(page + 1)}
              >
                <ChevronRight />
              </Button>
            </div>
          )}
        </div>
        <div className="feed">
          {rows?.length ? (
            rows.map((row) => (
              <details key={row.sequence}>
                <summary>
                  <ChevronRight size={14} />
                  <small>#{row.sequence}</small>
                  <code>{eventName(row)}</code>
                  <small>{"revision" in row ? "r" + row.revision : row.available_ns / 1e6 + " ms"}</small>
                </summary>
                <pre>{JSON.stringify(row, null, 2)}</pre>
              </details>
            ))
          ) : (
            <div className="empty-feed"><Activity /><p>{t.emptyEvents}</p></div>
          )}
        </div>
      </section>
      <Transport />
    </article>
  )
}

const root = createRootRoute({ component: App })
const routeTree = root.addChildren([
  createRoute({ getParentRoute: () => root, path: "/realtime", component: Conversation }),
  createRoute({ getParentRoute: () => root, path: "/models", component: Models }),
  createRoute({ getParentRoute: () => root, path: "/", component: Dictation }),
  createRoute({ getParentRoute: () => root, path: "/developer/events", component: Events }),
  createRoute({ getParentRoute: () => root, path: "/settings", component: Preferences }),
])
export function makeRouter() {
  return createRouter({ routeTree })
}
declare module "@tanstack/react-router" {
  interface Register {
    router: ReturnType<typeof makeRouter>
  }
}
