import { useEffect } from "react"
import { Link, useNavigate } from "@tanstack/react-router"
import {
  Combobox, ComboboxContent, ComboboxEmpty, ComboboxInput, ComboboxItem, ComboboxItemIndicator,
  ComboboxLabel, ComboboxList, ComboboxTrigger,
} from "@ui-sdk/react/combobox"
import { Field, FieldLabel } from "@ui-sdk/react/field"
import { Input } from "@ui-sdk/react/input"
import { Select, SelectContent, SelectItem, SelectLabel, SelectTrigger, SelectValue } from "@ui-sdk/react/select"
import { ArrowUpRight, AudioLines, Check, ChevronDown, CircleAlert, Pi, RefreshCw, Search, ShieldCheck, SquareTerminal, Sun } from "lucide-react"
import { Button } from "./components/ui/button"
import type { Labels } from "./i18n"
import type { useNative } from "./native"
import { defaultSelection, dialects, sources, type Provider } from "./providers"

type Props = { native: ReturnType<typeof useNative>; t: Labels }
const sourceIcons = { claude: Sun, codex: SquareTerminal, pi: Pi }

function useDiscovery(native: Props["native"]) {
  const { catalog, operation, providerError, run } = native
  useEffect(() => {
    if (!window.nsh || catalog || operation || providerError) return
    const timer = setTimeout(() => void run("providers"), 0)
    return () => clearTimeout(timer)
  }, [catalog, operation, providerError, run])
}

function SourceStatus({ native, t }: Props) {
  if (!window.nsh) return <p>{t.models.desktop}</p>
  if (native.operation?.type === "providers") return <p role="status">{t.models.loading}</p>
  if (native.providerError) return <p role="alert">{t.faults[native.providerError]}</p>
  if (!native.catalog) return native.operation ? <p>{t.models.busy}</p> : null
  const { warnings, providers } = native.catalog
  return <>
    {!!warnings.length && <p role="alert">{t.models.unavailable} · {warnings.map(source => sources[source]).join(", ")}</p>}
    {!providers.length && <p>{t.models.empty}</p>}
    {!native.saved && <p role="alert">{t.missing}</p>}
  </>
}

function ModelInput({ native, t, provider }: Props & { provider: Provider }) {
  const { selection, setSelection, operation } = native
  const choose = (model: string) => setSelection({ provider: provider.id, model })
  if (!provider.models.length) {
    return <Field>
      <FieldLabel>{t.live.model}</FieldLabel>
      <Input autoComplete="off" spellCheck={false} maxLength={256} disabled={!!operation}
        value={selection.model} onValueChange={choose} />
      <p>{t.models.manual}</p>
    </Field>
  }
  return (
    <Combobox value={selection.model || null} onValueChange={id => choose(id ?? "")} disabled={!!operation}>
      <ComboboxLabel>{t.models.model}</ComboboxLabel>
      <div className="model-search">
        <Search />
        <ComboboxInput placeholder={t.models.search} autoComplete="off" spellCheck={false} />
        <ComboboxTrigger aria-label={t.models.show}><ChevronDown /></ComboboxTrigger>
      </div>
      <ComboboxContent className="model-options">
        <ComboboxEmpty>{t.models.none}</ComboboxEmpty>
        <ComboboxList>
          {provider.models.map(item => (
            <ComboboxItem key={item.id} value={item.id} label={item.id} keywords={[item.label]} disabled={item.api === "unsupported"}>
              <div>
                <strong>{item.id}</strong>
                {item.label !== item.id && <small>{item.label}</small>}
              </div>
              <ComboboxItemIndicator><Check /></ComboboxItemIndicator>
            </ComboboxItem>
          ))}
        </ComboboxList>
      </ComboboxContent>
    </Combobox>
  )
}

function Details({ native, t }: Props) {
  const { provider, api, problem } = native.selected
  if (!provider) return null
  return <div className="provider-details">
    <ModelInput key={provider.id} provider={provider} native={native} t={t} />
    <dl>
      <div><dt>{t.models.host}</dt><dd>{provider.origin || "—"}</dd></div>
      <div><dt>{t.models.protocolLabel}</dt><dd>{api && api !== "unsupported" ? dialects[api] : "—"}</dd></div>
    </dl>
    {problem && <p role="alert">{t.models[problem]}</p>}
  </div>
}

function providerLabel(provider: Provider) {
  const source = sources[provider.source]
  return source === provider.name ? source : source + " · " + provider.name
}

export function ProviderPicker({ native, t }: Props) {
  useDiscovery(native)
  const providers = native.catalog?.providers ?? []
  const items = providers.map(p => ({ value: p.id, label: providerLabel(p) }))
  return <div className="provider-picker">
    <SourceStatus native={native} t={t} />
    {!!items.length && <>
      <Select items={items} value={native.selection.provider || null} disabled={!!native.operation}
        onValueChange={id => {
          const match = providers.find(p => p.id === id)
          if (match) native.setSelection(defaultSelection(match))
        }}>
        <SelectLabel>{t.models.provider}</SelectLabel>
        <SelectTrigger className="device-trigger"><SelectValue className="truncate" placeholder={t.models.provider} /><ChevronDown /></SelectTrigger>
        <SelectContent className="device-list">
          {items.map(item => <SelectItem key={item.value} value={item.value}>{item.label}</SelectItem>)}
        </SelectContent>
      </Select>
      <Details native={native} t={t} />
    </>}
    <Link to="/models">{t.models.title}<ArrowUpRight /></Link>
  </div>
}

export function ModelSettings({ native, t }: Props) {
  useDiscovery(native)
  const navigate = useNavigate()
  const { catalog, operation, selected } = native
  return (
    <section className="models-page">
      <div className="line">
        <h1>{t.models.title}</h1>
        <Button variant="outline" disabled={!!operation || !window.nsh} onClick={() => native.run("providers")}>
          <RefreshCw className={operation?.type === "providers" ? "animate-spin" : ""} />{t.models.refresh}
        </Button>
      </div>
      <p>{t.models.intro}</p>
      <SourceStatus native={native} t={t} />
      {!!catalog?.providers.length && <div className="models-layout">
        <div className="provider-list">
          {Object.entries(sources).map(([source, label]) => {
            const providers = catalog.providers.filter(p => p.source === source)
            if (!providers.length) return null
            const Icon = sourceIcons[providers[0].source]
            return <section key={source}>
              <h2><Icon />{label}</h2>
              {providers.map(provider => (
                <Button variant="ghost" key={provider.id} disabled={!!operation}
                  aria-pressed={selected.provider?.id === provider.id}
                  aria-label={providerLabel(provider)}
                  onClick={() => native.setSelection(defaultSelection(provider))}>
                  <span>{provider.name === label ? provider.origin || label : provider.name}</span>
                  {provider.problem ? <CircleAlert /> : <small>{provider.models.length || t.models.custom}</small>}
                </Button>
              ))}
            </section>
          })}
        </div>
        <section className="model-form">
          {selected.provider ? <>
            <div className="line">
              <h2>{providerLabel(selected.provider)}</h2>
              {selected.provider.preferred && <small>{t.models.default}</small>}
            </div>
            <Details native={native} t={t} />
            <Button className="apply-model" disabled={!!operation || !selected.ready} onClick={() => {
              native.useProvider()
              void navigate({ to: "/realtime" })
            }}><AudioLines />{t.models.use}</Button>
            <p>{t.models.send}</p>
          </> : <p>{t.faults.provider}</p>}
        </section>
      </div>}
      <p className="model-privacy"><ShieldCheck />{t.models.private}</p>
    </section>
  )
}
