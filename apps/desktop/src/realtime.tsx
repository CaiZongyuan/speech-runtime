import { useEffect, useRef, useState } from "react"
import { Field, FieldLabel } from "@ui-sdk/react/field"
import { Input } from "@ui-sdk/react/input"
import { Select, SelectContent, SelectItem, SelectLabel, SelectTrigger, SelectValue } from "@ui-sdk/react/select"
import { Tabs, TabsList, TabsPanel, TabsTab } from "@ui-sdk/react/tabs"
import { Switch, SwitchThumb } from "@ui-sdk/react/switch"
import {
  Activity, AudioLines, Boxes, ChevronDown, Clock3, Cloud, MessageSquareText, Mic, Repeat2, SlidersHorizontal,
  Square, TextQuote, Trash2, Volume2,
} from "lucide-react"
import { Button } from "./components/ui/button"
import { Textarea } from "./components/ui/textarea"
import type { RealtimeSnapshot } from "./native"
import { Device, RecognitionLanguage, RefreshDevices, SpeechLanguage, type SpeechProps } from "./speech-controls"
import { VoiceOrb } from "./voice-orb"
import { ProviderPicker } from "./model-settings"
import { ContextPanel, TimingPanel } from "./monitor"

function validEndpoint(value: string) {
  try {
    const url = new URL(value)
    if (url.username || url.password || value.includes("#") || value.includes("@")) return false
    return url.protocol === "https:" || (url.protocol === "http:" && ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname))
  } catch {
    return false
  }
}

function ReplySettings({ native, t, disabled }: Pick<SpeechProps, "native" | "t"> & { disabled: boolean }) {
  const { options, setOptions } = native
  const { responder, endpoint, model, reply } = options
  const modes = ["echo", "fixed", "provider", "http"] as const
  const ModeIcon = { echo: Repeat2, fixed: TextQuote, http: Cloud, provider: Boxes }[responder]
  const items = modes.map(value => ({ value, label: value === "provider" ? t.models.mode : t.live[value] }))
  const hint = { echo: t.live.echoHint, fixed: t.live.fixedHint, http: t.live.httpHint, provider: t.models.send }[responder]
  const modelId = responder === "provider" ? native.selection.model : model.trim()
  const glm = ["glm-5.3-flash", "glm-5.3", "glm-5.4"].includes(modelId.split("/").at(-1)?.toLowerCase() ?? "")
  return (
    <section className="reply-settings">
      <Select items={items} value={responder} disabled={disabled}
        onValueChange={(value) => {
          if (value) setOptions({ ...options, responder: value })
        }}>
        <SelectLabel>{t.live.mode}</SelectLabel>
        <SelectTrigger className="device-trigger mode-trigger">
          <ModeIcon /><SelectValue /><ChevronDown />
        </SelectTrigger>
        <SelectContent className="device-list">
          {items.map(({ value, label }) => <SelectItem key={value} value={value}>{label}</SelectItem>)}
        </SelectContent>
      </Select>
      <p>{hint}</p>
      {responder === "provider" && <ProviderPicker native={native} t={t} />}
      {responder === "fixed" && (
        <Field>
          <FieldLabel>{t.live.reply}</FieldLabel>
          <Textarea value={reply} onValueChange={reply => setOptions({ ...options, reply })}
            rows={3} disabled={disabled} spellCheck={false} autoComplete="off" maxLength={2000} />
        </Field>
      )}
      {responder === "http" && <>
        <Field>
          <FieldLabel>{t.live.endpoint}</FieldLabel>
          <Input value={endpoint} onValueChange={endpoint => setOptions({ ...options, endpoint })}
            disabled={disabled} autoComplete="off" spellCheck={false} maxLength={2048}
            placeholder="https://…/v1/chat/completions" />
          {endpoint && !validEndpoint(endpoint) && <p role="alert">{t.live.invalidEndpoint}</p>}
        </Field>
        <Field>
          <FieldLabel>{t.live.model}</FieldLabel>
          <Input value={model} onValueChange={model => setOptions({ ...options, model })}
            autoComplete="off" spellCheck={false} disabled={disabled} maxLength={256} />
        </Field>
      </>}
      {(responder === "provider" || responder === "http") && <div className="reply-policy">
        <label>
          <span>{t.monitor.voice}</span>
          <Switch aria-label={t.monitor.voice} checked={options.voiceMode} disabled={disabled}
            onCheckedChange={voiceMode => setOptions(current => ({ ...current, voiceMode }))}><SwitchThumb /></Switch>
        </label>
        <p>{options.voiceMode ? (glm ? t.monitor.glm : t.monitor.concise) : t.monitor.providerDefault}</p>
        <label>
          <span>{t.monitor.remember}</span>
          <Switch aria-label={t.monitor.remember} checked={options.rememberTurns} disabled={disabled}
            onCheckedChange={rememberTurns => setOptions(current => ({ ...current, rememberTurns }))}><SwitchThumb /></Switch>
        </label>
        <p>{t.monitor.rememberHint}</p>
      </div>}
    </section>
  )
}

function ConversationSettings({ native, t, recognition, setRecognition }: SpeechProps) {
  const disabled = !!native.operation
  return (
    <div className="conversation-settings">
      <ReplySettings native={native} t={t} disabled={disabled} />
      <section className="language-settings">
        <div className="line"><span>{t.recognition}</span><small>TinyASR</small></div>
        <RecognitionLanguage t={t} disabled={disabled} recognition={recognition} setRecognition={setRecognition} />
        <div className="line"><span>{t.speechLanguage}</span><small>NeuTTS Mini 1</small></div>
        <SpeechLanguage native={native} t={t} disabled={disabled} />
      </section>
      <section className="audio-settings">
        <div className="line">
          <h2>{t.live.audio}</h2>
          <RefreshDevices native={native} t={t} disabled={disabled || !window.nsh} />
        </div>
        <Device native={native} t={t} direction="input" disabled={disabled || !window.nsh} />
        <Device native={native} t={t} direction="output" disabled={disabled || !window.nsh} />
      </section>
    </div>
  )
}

function Transcript({ native, t }: Pick<SpeechProps, "native" | "t">) {
  const messages = native.conversation?.messages
  const last = messages?.at(-1)
  const list = useRef<HTMLOListElement>(null)
  const following = useRef(true)
  useEffect(() => {
    if (list.current && following.current) list.current.scrollTop = list.current.scrollHeight
  }, [last?.id, last?.text, last?.state])
  if (!messages?.length) return <div className="empty-feed"><MessageSquareText /><p>{t.live.empty}</p></div>
  return (
    <div className="chat-panel">
      <ol ref={list} aria-live="polite" aria-label={t.live.history} onScroll={({ currentTarget: el }) => {
        following.current = el.scrollHeight - el.clientHeight - el.scrollTop < 40
      }}>
        {messages.map(message => (
          <li key={message.role + message.id} data-speaker={message.role} data-state={message.state}>
            <div className="line">
              <strong>{message.role === "user" ? <Mic /> : <AudioLines />}{t.live[message.role]}</strong>
              {message.state !== "final" && <small>{message.state === "interrupted" ? t.live.interrupted : t.provisional}</small>}
            </div>
            <p>{message.text}</p>
          </li>
        ))}
      </ol>
      {!native.operation && <Button variant="ghost" onClick={native.clearConversation}>
        <Trash2 />{t.live.clear}
      </Button>}
    </div>
  )
}

function duration(ms: number) {
  const seconds = Math.floor(ms / 1000)
  return [Math.floor(seconds / 60), seconds % 60].map(value => String(value).padStart(2, "0")).join(":")
}

const ticks = Array.from({ length: 42 }, (_, position) => position)
function Meter({ label, levels, output = false }: { label: string; levels: number[]; output?: boolean }) {
  return (
    <div className="meter" data-direction={output ? "out" : "in"} role="img" aria-label={label}>
      {output ? <Volume2 /> : <Mic />}
      <div className="meter-strip">
        {ticks.map(position => {
          const value = levels.at(position - ticks.length) ?? 0
          return <i key={position} style={{ height: 3 + Math.sqrt(value) * 26 }} data-signal={value > 0.003} />
        })}
      </div>
    </div>
  )
}

function stageLabel(t: SpeechProps["t"], active: boolean, snapshot?: RealtimeSnapshot) {
  if (!active) return snapshot ? t.live.ended : t.live.ready
  if (!snapshot || snapshot.phase === "preparing") return t.preparing
  const timing = snapshot.monitor?.turns.at(-1)?.offsets
  if (snapshot.phase === "thinking" && timing?.first_reasoning != null && timing.first_text == null) return t.monitor.reasoning
  return t.live[snapshot.phase]
}

export function Realtime(props: SpeechProps) {
  const { native, t } = props
  const { operation, options, conversation, liveError: error } = native
  const active = operation?.type === "realtime"
  const [panel, setPanel] = useState(active ? "transcript" : "config")
  const [selectedTurn, selectTurn] = useState<number>()
  const inspecting = panel === "monitor"
  const monitor = conversation?.monitor
  const lastTurn = monitor?.turns.at(-1)
  const turn = monitor?.turns.find(item => item.number === selectedTurn) ?? lastTurn
  const input = active ? conversation?.input_levels ?? [] : []
  const output = active ? conversation?.output_levels ?? [] : []
  const label = operation?.stopping && active ? t.stopping : stageLabel(t, active, conversation)
  const latest = active ? conversation?.messages.at(-1)?.text : undefined
  const caption = latest && latest.length > 86 ? "…" + Array.from(latest).slice(-82).join("") : latest
  const blocked = {
    echo: false,
    fixed: !options.reply.trim(),
    http: !validEndpoint(options.endpoint) || !options.model.trim(),
    provider: !native.selected.ready,
  }[options.responder]
  const startLabel = conversation ? t.live.again : t.live.start

  function start() {
    void native.run("realtime")
  }

  const job = active ? operation.job : undefined
  useEffect(() => {
    if (job) {
      selectTurn(undefined)
      setPanel(current => current === "monitor" ? current : "transcript")
    }
  }, [job])
  useEffect(() => {
    if (error) {
      selectTurn(undefined)
      setPanel(lastTurn?.fault ? "monitor" : "config")
    }
  }, [error, lastTurn?.fault])

  const callControl = active ? (
    <Button className="call-button stop" disabled={operation.stopping} onClick={native.stop}>
      <Square fill="currentColor" />{t.live.end}
    </Button>
  ) : (
    <Button className="call-button" onClick={start} disabled={!!operation || blocked || !window.nsh}
      data-agent-confirm={options.responder === "provider" ? t.models.send : options.responder === "http" ? t.live.httpHint : startLabel}>
      <Mic />{startLabel}
    </Button>
  )

  return <>
    <article className="live-room" data-inspecting={inspecting} data-phase={active ? conversation?.phase ?? "preparing" : "idle"}>
      <div className="line room-title">
        <h1>{t.live.title}</h1>
        {inspecting && <small role="status">{label}</small>}
        {!inspecting && options.responder === "http" && <span className="network-mode"><Cloud />{t.live.http}</span>}
        {!inspecting && options.responder === "provider" && native.selected.ready && (
          <span className="network-mode" title={native.selected.provider?.origin}>
            <Boxes /><span className="truncate">{native.selection.model}</span>
          </span>
        )}
        <div className="timer" aria-label={t.live.time}><Clock3 />{duration(conversation?.elapsed_ms ?? 0)}</div>
        {inspecting && callControl}
      </div>
      {inspecting ? (
        <TimingPanel t={t} data={monitor} turn={turn} select={selectTurn} />
      ) : <div className="voice-stage">
        <VoiceOrb level={Math.max(0, ...input.slice(-2), ...output.slice(-2))} />
        <h2 role="status">{label}</h2>
        {error ? <p role="alert">{t.faults[error]}</p> : (
          <p className="caption">{!window.nsh ? t.live.desktop : lastTurn?.status === "silent" && !active ? t.monitor.silent : caption || t.live.hint}</p>
        )}
        {callControl}
      </div>}
      <div className="live-readout">
        {conversation && !inspecting && <dl className="live-stats">
          <div><dt>{t.live.turns}</dt><dd>{conversation.turns}</dd></div>
          <div><dt>{t.live.cuts}</dt><dd>{conversation.interruptions}</dd></div>
          <div title={t.live.delayHint}><dt>{t.live.delay}</dt><dd>{conversation.first_pcm_ms === null ? "—" : Math.round(conversation.first_pcm_ms) + " ms"}</dd></div>
          {lastTurn?.status === "silent" && <div><dt>{t.monitor.silent}</dt></div>}
        </dl>}
        <div className="meter-pair">
          <Meter label={t.currentLevel} levels={input} />
          <Meter label={t.live.levels} levels={output} output />
        </div>
      </div>
    </article>
    <aside className="live-panel">
      <Tabs value={panel} onValueChange={value => value && setPanel(value)}>
        <TabsList aria-label={t.live.title}>
          <TabsTab value="config"><SlidersHorizontal />{t.live.config}</TabsTab>
          <TabsTab value="transcript"><MessageSquareText />{t.live.history}</TabsTab>
          <TabsTab value="monitor"><Activity />{t.monitor.title}</TabsTab>
        </TabsList>
        <TabsPanel value="config"><ConversationSettings {...props} /></TabsPanel>
        <TabsPanel value="transcript"><Transcript native={native} t={t} /></TabsPanel>
        <TabsPanel value="monitor"><ContextPanel t={t} data={monitor} turn={turn} mode={options.responder} /></TabsPanel>
      </Tabs>
    </aside>
  </>
}
