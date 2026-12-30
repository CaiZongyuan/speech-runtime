import { Field, FieldLabel } from "@ui-sdk/react/field"
import { Input } from "@ui-sdk/react/input"
import { SegmentedControl, SegmentedControlItem } from "@ui-sdk/react/segmented-control"
import { Select, SelectContent, SelectItem, SelectLabel, SelectTrigger, SelectValue } from "@ui-sdk/react/select"
import { ChevronDown, Mic, RefreshCw, Square, Volume2 } from "lucide-react"
import { Button } from "./components/ui/button"
import { Textarea } from "./components/ui/textarea"
import { languages, speechEngines, type Labels, type Locale } from "./i18n"
import { miliVoices, shortcutKeys, type useNative } from "./native"

type Props = { native: ReturnType<typeof useNative>; t: Labels }

export function Stop({ native, t }: Props) {
  const { operation } = native
  if (!operation || operation.type === "devices" || operation.type === "providers") return null
  const label = { shortcut: t.disableShortcut, capture: t.stop, speak: t.stopPlayback, realtime: t.live.end }[operation.type]
  return (
    <Button className="stop" disabled={operation.stopping} onClick={native.stop}>
      <Square fill="currentColor" />
      {operation.stopping ? t.stopping : label}
    </Button>
  )
}

export function ShortcutStatus({ native, t }: Props) {
  const { operation, options } = native
  if (operation?.type !== "shortcut") return null
  const state = operation.shortcut ?? "preparing"
  const status = state === "preparing" || state === "listening" ? t[state] : t.shortcutStatus[state]
  return <p role="status">Shift + {options.key} · {operation.stopping ? t.stopping : status}</p>
}

export function ShortcutSettings({ native, t }: Props) {
  if (!native.shortcutAvailable) return null
  const { operation, options, setOptions, shortcutDraft } = native
  return (
    <section className="shortcut">
      <h2>{t.shortcut}</h2>
      <p>{t.shortcutHint}</p>
      <SegmentedControl
        aria-label={t.shortcut} disabled={!!operation} value={options.key}
        onValueChange={(key) => {
          const chosen = shortcutKeys.find((candidate) => candidate === key)
          if (chosen) setOptions({ ...options, key: chosen })
        }}
      >
        {shortcutKeys.map((key) => <SegmentedControlItem value={key} key={key}>Shift + {key}</SegmentedControlItem>)}
      </SegmentedControl>
      {operation?.type === "shortcut" ? <ShortcutStatus native={native} t={t} /> : (
        <Button disabled={!!operation || !!shortcutDraft} data-agent-confirm={t.shortcutHint} onClick={() => native.run("shortcut")}>
          {t.enableShortcut}
        </Button>
      )}
      {native.error && <p role="alert">{t.faults[native.error]}</p>}
    </section>
  )
}

export function Device({ native, t, direction, disabled }: Props & { direction: "input" | "output"; disabled: boolean }) {
  const { options, setOptions, devices } = native
  const items = [{ value: "default", label: t.system }]
  devices.forEach((device, index) => {
    if (device[direction]) items.push({ value: String(index), label: device.name })
  })
  return (
    <Select
      items={items}
      disabled={disabled}
      value={String(options[direction] ?? "default")}
      onValueChange={(value) => {
        if (value) setOptions({ ...options, [direction]: value === "default" ? null : Number(value) })
      }}
    >
      <SelectLabel>{direction === "input" ? t.microphone : t.speaker}</SelectLabel>
      <SelectTrigger className="device-trigger">
        {direction === "input" ? <Mic /> : <Volume2 />}
        <SelectValue className="truncate" />
        <ChevronDown size={15} className="shrink-0" />
      </SelectTrigger>
      <SelectContent className="device-list">
        {items.map((item) => <SelectItem key={item.value} value={item.value}>{item.label}</SelectItem>)}
      </SelectContent>
    </Select>
  )
}

export type SpeechProps = Props & {
  recognition: Locale
  setRecognition: (language: Locale) => void
}

export function RecognitionLanguage({ t, recognition, setRecognition, disabled }: Omit<SpeechProps, "native"> & { disabled: boolean }) {
  return (
    <SegmentedControl
      aria-label={t.recognition} disabled={disabled} value={recognition}
      onValueChange={(value) => {
        if (value && Object.hasOwn(languages, value)) setRecognition(value as Locale)
      }}
    >
      {Object.entries(languages).map(([locale, label]) => (
        <SegmentedControlItem key={locale} value={locale} lang={locale}>{label}</SegmentedControlItem>
      ))}
    </SegmentedControl>
  )
}

export function SynthesisSettings({ native, t, disabled }: Props & { disabled: boolean }) {
  const { options, setOptions } = native
  const mili = options.ttsEngine === "mili"
  return <>
    <span className="line">{t.speechEngine}</span>
    <SegmentedControl
      aria-label={t.speechEngine} disabled={disabled} value={options.ttsEngine}
      onValueChange={(ttsEngine) => {
        if (ttsEngine) setOptions({ ...options, ttsEngine })
      }}
    >
      {Object.entries(speechEngines).map(([value, label]) => (
        <SegmentedControlItem key={value} value={value}>{label}</SegmentedControlItem>
      ))}
    </SegmentedControl>
    <span className="line">
      {mili ? t.miliVoice : t.speechLanguage}
      {mili && <small>{t.chineseOnly}</small>}
    </span>
    {mili ? (
      <SegmentedControl
        aria-label={t.miliVoice} aria-description={t.chineseOnly} disabled={disabled} value={options.miliVoice}
        onValueChange={(miliVoice) => {
          if (miliVoice) setOptions({ ...options, miliVoice })
        }}
      >
        {miliVoices.map(voice => (
          <SegmentedControlItem key={voice} value={voice}>{t.miliVoices[voice]}</SegmentedControlItem>
        ))}
      </SegmentedControl>
    ) : (
      <SegmentedControl
        aria-label={t.speechLanguage} disabled={disabled} value={options.neuttsLanguage}
        onValueChange={(neuttsLanguage) => {
          if (neuttsLanguage) setOptions({ ...options, neuttsLanguage })
        }}
      >
        <SegmentedControlItem value="zh">{t.chinese}</SegmentedControlItem>
        <SegmentedControlItem value="en" lang="en">English</SegmentedControlItem>
      </SegmentedControl>
    )}
  </>
}

export function RefreshDevices({ native, t, disabled }: Props & { disabled: boolean }) {
  return (
    <Button variant="ghost" size="icon" title={t.refresh} aria-label={t.refresh}
      disabled={disabled} onClick={() => native.run("devices")}>
      <RefreshCw className={native.operation?.type === "devices" ? "animate-spin" : ""} />
    </Button>
  )
}

type Controls = SpeechProps & {
  loading: boolean
  start: () => void
  draft: string
}

export function SpeechControls({ native, t, recognition, setRecognition, start, draft, loading }: Controls) {
  const { options, setOptions, operation, submitted, stopped } = native
  const disabled = !!operation || loading
  return (
    <section className="speech-controls">
      <div className="line">
        <h2>{t.capture}</h2>
        <RefreshDevices native={native} t={t} disabled={disabled} />
      </div>
      <Device native={native} t={t} direction="input" disabled={disabled} />
      <span>{t.recognition}</span>
      <RecognitionLanguage t={t} recognition={recognition} setRecognition={setRecognition} disabled={disabled} />
      <span>{t.draftMode}</span>
      <SegmentedControl
        aria-label={t.draftMode} disabled={disabled} value={options.clean ? "clean" : "verbatim"}
        onValueChange={(value) => value && setOptions({ ...options, clean: value === "clean" })}
      >
        <SegmentedControlItem value="clean">{t.clean}</SegmentedControlItem>
        <SegmentedControlItem value="verbatim">{t.verbatim}</SegmentedControlItem>
      </SegmentedControl>
      <Button className="record-button" disabled={disabled} onClick={start} data-agent-confirm={t.start}>
        <Mic />{t.start}
      </Button>
      <h2>{t.synthesis}</h2>
      <Device native={native} t={t} direction="output" disabled={disabled} />
      <SynthesisSettings native={native} t={t} disabled={disabled} />
      <Button variant="outline" disabled={disabled || !draft.trim()} onClick={() => native.run("speak", draft)} data-agent-confirm={t.speak}>
        <Volume2 />{t.speak}
      </Button>
      {submitted !== undefined && <small>{t.submittedFrames} · {submitted}</small>}
      {stopped && <p role="status">{t.stopped}</p>}
      {native.error && <p role="alert">{t.faults[native.error]}</p>}
    </section>
  )
}

export function DictionarySettings({ native, t }: Props) {
  const { options, setOptions, operation } = native
  return (
    <section className="terms">
      <Field>
        <FieldLabel>{t.dictionary}</FieldLabel>
        <Textarea
          value={options.dictionary} onValueChange={(dictionary) => setOptions({ ...options, dictionary })}
          disabled={!!operation} spellCheck={false} autoComplete="off" maxLength={262144}
          placeholder='{"entries":[{"preferred":"Rust","aliases":["rust"],"project":"sdk"}]}'
        />
      </Field>
      <Field>
        <FieldLabel>{t.project}</FieldLabel>
        <Input
          value={options.project} onValueChange={(project) => setOptions({ ...options, project })}
          disabled={!!operation} spellCheck={false} autoComplete="off" maxLength={128}
        />
      </Field>
      <p>{t.termsHint}</p>
    </section>
  )
}
