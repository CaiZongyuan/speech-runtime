import { ChevronLeft, ChevronRight, Timer, TriangleAlert } from "lucide-react"
import { speechEngines, type Labels } from "./i18n"
import { miliVoices, type Diagnostics, type Turn } from "./native"
import { Button } from "./components/ui/button"

type Time = number | null | undefined
function span(start: Time, end: Time) {
  if (start == null || end == null || end < start) return null
  return end - start
}

function duration(value: Time) {
  return value == null ? "—" : value + " ms"
}

function rows(turn: Turn, remote: boolean, t: Labels) {
  const { offsets: o, first_segment_ms: segment, first_pcm_ms: pcm } = turn
  const m = t.monitor
  function phase(label: string, from: Time, to: Time, note?: string) {
    const pending = turn.status === "running" && from != null && to == null
    return { label, pending, value: span(from, pending ? turn.elapsed_ms : to), note }
  }
  const ready = o.output_ready == null || o.first_text == null ? null : Math.max(o.output_ready, o.first_text)
  const boundary = { Sentence: m.sentence, Phrase: m.phrase, Timeout: m.timeout, Length: m.length, End: m.end }
  return [
    phase(m.endpoint, turn.endpoint_ms == null ? null : 0, turn.endpoint_ms, m[turn.endpoint]),
    phase(m.queue, 0, o.worker),
    phase(m.output, o.worker, o.output_ready),
    phase(remote ? m.model : m.local, o.request, o.first_text),
    phase(m.segment, ready, segment, boundary[turn.first_boundary as keyof typeof boundary]),
    phase(m.synthesis, segment, pcm),
    phase(m.render, pcm, o.first_render),
  ]
}

type Props = { t: Labels; data?: Diagnostics; turn?: Turn }

export function TimingPanel({ t, data, turn, select }: Props & { select: (id?: number) => void }) {
  const m = t.monitor
  const stages = turn ? rows(turn, !!data?.context.protocol, t) : []
  const longest = Math.max(0, ...stages.map(s => s.value ?? 0))
  const slow = stages.find(s => s.value === longest && longest > 0)
  const current = stages.find(s => s.pending && s.value === longest) ?? stages.find(s => s.pending)
  const turns = data?.turns ?? []
  const index = turns.findIndex(r => r.number === turn?.number)
  const o = turn?.offsets
  const end = o?.first_render ?? (turn?.status === "running" ? turn.elapsed_ms : null)
  const total = turn?.endpoint_ms != null && end != null ? turn.endpoint_ms + end : null
  const status = { completed: m.ended, interrupted: t.live.interrupted, running: m.active, failed: m.failed, silent: m.silent }
  return (
    <section className="timing-panel">
      {turn && o ? <>
        <div className="line turn-selector">
          <Button size="icon" variant="outline" aria-label={m.previous} title={m.previous} disabled={index <= 0}
            onClick={() => select(turns[index - 1].number)}><ChevronLeft /></Button>
          <h2>{m.turn} {turn.number}</h2>
          <Button size="icon" variant="outline" aria-label={m.next} title={m.next} disabled={index === turns.length - 1}
            onClick={() => select(index + 2 === turns.length ? undefined : turns[index + 1].number)}><ChevronRight /></Button>
          {index < turns.length - 1 && <Button size="sm" variant="ghost" onClick={() => select()}>{m.latest}</Button>}
          <small>{status[turn.status]}</small>
        </div>
        <div className="timing-summary">
          <div><small>{m.total}</small><strong>{duration(total)}{current && o.first_render == null && total != null && "+"}</strong></div>
          {(current || slow) && <div><small>{current ? m.active : m.longest}</small><strong>{(current ?? slow)?.label}</strong></div>}
        </div>
        <dl className="timing-rows">
          {stages.map(row => (
            <div key={row.label} data-pending={row.pending} data-slowest={slow === row}>
              <dt title={row.note}>{row.label}{row.note && <small>{row.note}</small>}</dt>
              <dd>
                <span className="bar-track"><span style={{ width: (longest ? (row.value ?? 0) / longest * 100 : 0) + "%" }} /></span>
                <span>{duration(row.value)}{row.pending && row.value != null && "+"}</span>
              </dd>
            </div>
          ))}
        </dl>
        <p className="timing-note">{m.timing}</p>
        {data?.context.protocol && <>
          <h2>{m.network}</h2>
          <dl className="metric-grid">
            <div><dt>{m.headers}</dt><dd>{duration(span(o.request, o.response_headers))}</dd></div>
            <div><dt>{m.event}</dt><dd>{duration(span(o.request, o.first_event))}</dd></div>
            <div><dt>{m.firstReasoning}</dt><dd>{duration(span(o.request, o.first_reasoning))}</dd></div>
            <div><dt>{m.waitText}</dt><dd>{duration(span(o.first_reasoning, o.first_text))}</dd></div>
          </dl>
        </>}
        <h2>{m.details}</h2>
        <dl className="metric-grid">
          <div><dt>{m.speech}</dt><dd>{duration(turn.speech_ms)}</dd></div>
          <div><dt>{m.asr}</dt><dd>{duration(turn.asr_ms)}</dd></div>
          <div><dt>{m.response}</dt><dd>{duration(span(o.request, o.response_end))}</dd></div>
          <div><dt>{m.allSpeech}</dt><dd>{duration(span(turn.first_segment_ms, o.synthesis_end))}</dd></div>
          <div><dt>{m.playback}</dt><dd>{duration(o.playback_end)}</dd></div>
        </dl>
      </> : <div className="empty-feed"><Timer /><p>{m.empty}</p></div>}
      <h2>{m.loads}</h2>
      <dl className="metric-grid">
        <div><dt>{m.asrLoad}</dt><dd>{duration(data?.asr_load_ms)}</dd></div>
        <div><dt>{m.ttsLoad}</dt><dd>{duration(data?.tts_load_ms)}</dd></div>
      </dl>
    </section>
  )
}

export function ContextPanel({ t, data, turn, mode }: Props & { mode: Diagnostics["context"]["mode"] }) {
  const m = t.monitor
  if (!data) return (
    <section className="request-panel">
      <h2>{m.context}</h2>
      <dl><div><dt>{t.live.mode}</dt><dd>{mode === "provider" ? t.models.mode : t.live[mode]}</dd></div></dl>
      <h3>{mode === "http" || mode === "provider" ? m.notSent : m.localOnly}</h3>
      <p>{mode === "echo" ? t.live.echoHint : mode === "fixed" ? t.live.fixedHint : t.models.send}</p>
    </section>
  )
  const c = data.context
  const source = c.mode === "provider" ? c.provider : t.live[c.mode]
  const voice = miliVoices.find(value => value === c.mili_voice)
  const miliFault = turn?.fault === "mili" || turn?.fault === "mili_model"
  const statusEngine = c.tts_engine === "mili" || miliFault ? speechEngines.mili : "NeuTTS"
  const reasoning = turn?.offsets.first_reasoning != null || (turn?.reasoning_tokens ?? 0) > 0
  return (
    <section className="request-panel">
      <h2>{m.context}</h2>
      <dl>
        <div><dt>{t.live.mode}</dt><dd>{source}</dd></div>
        {c.protocol && <div><dt>{m.route}</dt><dd>{m.direct}</dd></div>}
        {c.model && <div><dt>{t.models.model}</dt><dd>{c.model}</dd></div>}
        {c.origin && <div><dt>{t.models.host}</dt><dd>{c.origin}</dd></div>}
        {c.protocol && <div><dt>{t.models.protocolLabel}</dt><dd>{c.protocol}</dd></div>}
        {c.protocol && <>
          <div><dt>{m.effort}</dt><dd>{c.requested_effort === "low" ? m.low : m.providerDefault}</dd></div>
          <div><dt>{m.observed}</dt><dd>{reasoning ? m.detected : m.unknown}</dd></div>
          <div><dt>{m.tokens}</dt><dd>{turn?.reasoning_tokens ?? "—"}</dd></div>
        </>}
        <div><dt>{m.history}</dt><dd>{!c.protocol ? m.localOnly : turn?.offsets.request == null ? "—" : turn.history.length * 2}</dd></div>
        <div><dt>{t.recognition}</dt><dd>{c.language}</dd></div>
        {c.tts_engine && <div><dt>{t.speechEngine}</dt><dd>{speechEngines[c.tts_engine]}</dd></div>}
        {c.mili_voice && <div><dt>{t.miliVoice}</dt><dd>{voice ? t.miliVoices[voice] : c.mili_voice}</dd></div>}
        <div><dt>{t.speechLanguage}</dt><dd>{c.speech_language}</dd></div>
      </dl>
      {turn?.fault && <div className="turn-fault" role="alert">
        <strong><TriangleAlert />{m.failed}{turn.failed_segment != null && " · " + m.segmentId + " " + turn.failed_segment}
          {turn.status_code != null && " · " + statusEngine + " " + turn.status_code}</strong>
        <p>{t.faults[turn.fault]}</p>
      </div>}
      {c.protocol && <><h3>{m.system}</h3><p>{c.instructions ?? m.none}</p></>}
      {turn && turn.history.length > 0 && <details className="prior-turns">
        <summary>{m.prior} · {turn.history.length}</summary>
        {turn.history.map((exchange, index) => <div key={turn.number + "-" + index}>
          <strong>{t.live.user}</strong><p>{exchange.user}</p>
          <strong>{t.live.assistant}</strong><p>{exchange.assistant}</p>
        </div>)}
      </details>}
      {turn && <>
        <h3>{m.prompt}</h3><p>{turn.input}</p>
        {c.protocol && turn.offsets.request == null && <small>{m.notSent}</small>}
        <h3>{c.protocol ? m.reply : t.live.assistant}</h3><p>{turn.reply || "—"}</p>
        <h3>{m.spoken} · {turn.segments}</h3><p>{turn.spoken || "—"}</p>
      </>}
      <h3>{m.hints}</h3><p>{c.hotwords.join(" · ") || m.none}</p>
      <small>{m.partial}</small>
    </section>
  )
}
