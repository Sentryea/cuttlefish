import { useEffect, useMemo, useRef, useState } from 'react'
import { AppWindow, ArrowUpRight, Plus, RefreshCw } from 'lucide-react'
import { ChoiceSelect } from './ChoiceSelect'
import { ButtonToggle, Notice, ValueControl } from './controls'
import { nodeName } from './displayNames'
import { messageOf, request, type Commit } from './engine'
import { t } from './i18n'
import { message } from './messages'
import { GainControl } from './NodeControls'
import { ChannelLevel } from './NodeLevels'
import { newNode } from './Inspector'
import type { ApplicationVolume, AudioApplication, AudioApplications, CanvasNode, Profile, Telemetry } from './protocol'

type AppNode = Extract<CanvasNode, { kind: 'source' }>
type Apply = (patch: { volume?: number; muted?: boolean }) => Promise<unknown>
const isApp = (node: CanvasNode): node is AppNode => node.kind === 'source' && node.source_kind === 'application' && !node.pending
const isOutput = (node: CanvasNode) => node.kind === 'monitor' || node.kind === 'plugin' && ['device_output', 'network_send'].includes(node.runtime)

function destinationNames(profile: Profile, start: string) {
  const edges = new Map<string, string[]>()
  for (const wire of profile.wires) {
    const targets = edges.get(wire.from.node) ?? []
    targets.push(wire.to.node)
    edges.set(wire.from.node, targets)
  }
  const reached = new Set<string>([start])
  const queued = [start]
  while (queued.length) {
    for (const target of edges.get(queued.pop()!) ?? []) {
      if (reached.has(target)) continue
      reached.add(target)
      queued.push(target)
    }
  }
  const outputs = profile.nodes.filter(node => reached.has(node.id) && isOutput(node)).map(nodeName)
  const bus = profile.nodes.find(node => node.kind === 'bus' && reached.has(node.id))
  if (bus && profile.device_id !== null) outputs.push(nodeName(bus))
  if (outputs.length === 0 && bus) return [nodeName(bus)]
  return outputs
}

export function ApplicationMixer({ visible, profile, telemetry, commit, disabled, added, onApplications }: {
  visible: boolean; profile: Profile; telemetry: Telemetry | null; commit: Commit; disabled: boolean
  added: (id: string, reveal: boolean) => void; onApplications: (value: AudioApplications) => void
}) {
  const [catalog, setCatalog] = useState<AudioApplications | null>(null)
  const [error, setError] = useState('')
  const [attempt, retry] = useState(0)
  const [filter, setFilter] = useState('')
  useEffect(() => {
    if (!visible) return
    let active = true
    let timer: ReturnType<typeof setTimeout>
    async function poll() {
      try {
        const value = await request({ op: 'io.applications' })
        if (active) { setCatalog(value); onApplications(value); setError('') }
      } catch (error) {
        if (active) setError(messageOf(error))
      }
      if (active) timer = setTimeout(poll, 2000)
    }
    void poll()
    return () => { active = false; clearTimeout(timer) }
  }, [visible, attempt, onApplications])
  const appNodes = useMemo(() => profile.nodes.filter(isApp), [profile])
  const destinations = useMemo(() => new Map(appNodes.map(node => [node.id, destinationNames(profile, node.id)])), [profile, appNodes])
  const outputChoices = profile.nodes.filter(node => isOutput(node) || node.kind === 'bus')
  const index = new Map((catalog?.applications ?? []).map(application => [application.id, application]))
  const matches = (name: string) => name.toLocaleLowerCase().includes(filter.trim().toLocaleLowerCase())
  const available = (catalog?.applications ?? []).filter(application => !appNodes.some(node => node.uid === application.id))
  const shown = appNodes.filter(node => matches(node.name))
  const suggested = available.filter(application => matches(application.name))
  return <section className="application-mixer" aria-label={t("应用混音")} hidden={!visible}>
    <div className="mixer-tools">
      <input type="search" aria-label={t("搜索应用")} placeholder={t("搜索应用…")} value={filter} onChange={event => setFilter(event.target.value)} />
      <button className="icon-button" aria-label={t("刷新应用")} title={t("刷新应用")} onClick={() => retry(value => value + 1)}><RefreshCw size={15} /></button>
    </div>
    {(error || catalog?.application_capture_error) && <Notice message={error || catalog!.application_capture_error!} />}
    {shown.length > 0 && <div className="mixer-tracks"><h3>{t("方案中的应用")}</h3>{shown.map(node => {
      const application = index.get(node.uid)
      const stream = telemetry?.streams.find(item => item.node === node.id)
      const peaks = telemetry?.node_levels?.find(item => item.node === node.id)?.levels
      const patch: Apply = patch => commit({ op: 'node.update', id: profile.id, node: node.id, patch })
      const targets = destinations.get(node.id) ?? []
      return <div className="mixer-track" key={node.id}>
        <div className="mixer-track-heading"><span className="mixer-app-icon"><AppIcon application={application} /></span>
          <strong title={node.name}>{node.name}</strong>
          <button className="icon-button" title={t("定位节点")} aria-label={t("定位{name}节点", { name: node.name })} onClick={() => added(node.id, true)}><ArrowUpRight size={15} /></button>
        </div>
        <div className="mixer-levels">{[0, 1].map(channel => <ChannelLevel key={channel} name={`${node.name} · ${channel === 0 ? 'L' : 'R'}`} level={peaks?.[channel]}
          running={profile.enabled && node.enabled && stream?.state === 'running'} idleLabel={profile.enabled ? t("等待读数") : t("已停止")} missingLabel={t("等待读数")} />)}</div>
        <GainControl label={t("方案增益")} value={node.volume} disabled={disabled} commit={volume => patch({ volume })}>
          <ButtonToggle label={t("静音")} checked={node.muted} disabled={disabled} caution onChange={muted => void patch({ muted })} />
        </GainControl>
        <p className="mixer-destination" title={targets.join('、')}>{targets.length ? t("送往 {name}", { name: targets.join('、') }) : t("未连接输出")}</p>
        {outputChoices.length ? <ChoiceSelect label={t("为{name}接线", { name: node.name })} placeholder={t("接到输出…")} value={null}
          options={outputChoices.map(output => ({ value: output.id, label: nodeName(output) }))} disabled={disabled}
          onChange={output => void commit({ op: 'application.route', id: profile.id, node: node.id, output })} />
          : <p className="help-text">{t("可从节点库添加录音、监听或虚拟输出。")}</p>}
        <ApplicationSystemVolume uid={node.uid} available={visible && !!application} disabled={disabled} />
        {stream?.error && <p className="warning" role="status">{message(stream.error)}</p>}
      </div>
    })}</div>}
    {suggested.length > 0 && <div className="mixer-discovery"><h3>{t("可加入的应用")}</h3>{suggested.map(application =>
      <div className="mixer-discovered" key={application.id}>
        <button className="catalog-row" title={application.name} aria-label={t("添加{label}", { label: application.name })} disabled={disabled}
          onClick={() => void commit({ op: 'source.add', id: profile.id, source_kind: 'application', uid: application.id }).then(result => {
            const node = result && newNode(profile, result)
            if (node) added(node.id, true)
          })}><AppIcon application={application} /><span><strong>{application.name}</strong></span><Plus size={15} /></button>
        <ApplicationSystemVolume uid={application.id} available={visible} disabled={disabled} />
      </div>)}</div>}
    {!error && !catalog && <p className="catalog-note" role="status">{t("正在读取播放应用…")}</p>}
    {catalog && !catalog.application_capture_error && !shown.length && !suggested.length &&
      <p className="catalog-note">{filter.trim() ? t("没有匹配的应用") : t("请先让一个应用播放音频")}</p>}
    {profile.nodes.some(node => node.kind === 'source' && node.source_kind === 'system') &&
      <p className="catalog-note">{t("系统音频包含默认输出上的混音。若同一应用听到两次，请停用一路或将它们接到不同输出。")}</p>}
  </section>
}

function AppIcon({ application }: { application?: AudioApplication }) {
  return application?.icon ? <img src={application.icon} width={16} height={16} alt="" /> : <AppWindow size={16} />
}

function ApplicationSystemVolume({ uid, available, disabled }: { uid: string; available: boolean; disabled: boolean }) {
  const [expanded, setExpanded] = useState(false)
  const [value, setValue] = useState<ApplicationVolume | null>(null)
  const [error, setError] = useState('')
  const [writing, setWriting] = useState(false)
  const version = useRef(0)
  useEffect(() => {
    if (!expanded || !available || writing) return
    let active = true
    let timer: ReturnType<typeof setTimeout>
    async function poll() {
      const current = version.current
      try {
        const next = await request({ op: 'application.volume', uid })
        if (active && current === version.current) { setValue(next); setError('') }
      } catch (error) {
        if (active && current === version.current) { setValue(null); setError(messageOf(error)) }
      }
      if (active) timer = setTimeout(poll, 1500)
    }
    void poll()
    return () => { active = false; clearTimeout(timer) }
  }, [available, expanded, uid, writing])
  const apply: Apply = async patch => {
    version.current++
    setWriting(true)
    try { setValue(await request({ op: 'application.volume', uid, ...patch })); setError('') }
    catch (error) { setError(messageOf(error)) }
    finally { setWriting(false) }
  }
  const locked = disabled || writing || !value?.writable
  return <details className="audio-advanced" onToggle={event => setExpanded(event.currentTarget.open)}>
    <summary>{t("系统播放音量")}</summary>
    <p className="help-text">{t("控制此应用在 Windows 中的播放音量。")}</p>
    {!available || value?.sessions === 0 ? <p className="help-text">{t("此应用当前没有 Windows 播放会话。")}</p>
      : error ? <p className="warning" role="status">{message(error)}</p>
      : !value ? <p className="help-text" role="status">{t("正在读取系统音量…")}</p>
      : <>
        {!value.writable && <p className="help-text">{t("Windows 暂不允许修改此播放会话。")}</p>}
        {value.volume === null && <p className="help-text">{t("多个播放会话的音量不同。移动滑块可统一设置。")}</p>}
        <ValueControl label={t("Windows 音量")} min={0} max={100} value={Math.round((value.volume ?? 1) * 100)} unit="%" disabled={locked} commit={volume => apply({ volume: volume / 100 })} />
        {value.muted === null && <p className="help-text">{t("部分会话已静音。")}</p>}
        <ButtonToggle label={t("系统静音")} checked={value.muted === true} disabled={locked} caution onChange={muted => void apply({ muted })} />
      </>}
  </details>
}
