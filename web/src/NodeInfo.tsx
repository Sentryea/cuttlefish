import { ArrowRightLeft, Cable, CircleAlert, CircleCheck, Clock3, Unplug, VolumeX, Waves } from 'lucide-react'
import { HoverDetails } from './HoverDetails'
import { inputChannels, isAnalyzer, isProcessor, outputChannels } from './graph'
import { message } from './messages'
import { number, t } from './i18n'
import type { NodeContext } from './NodeControls'
import type { CanvasNode } from './protocol'

const rateText = (rate: number) => `${number(rate / 1000, rate % 10 ? 3 : rate % 100 ? 2 : rate % 1000 ? 1 : 0)}kHz`
export function NodeInfo({ node, context, used, failure }: { node: CanvasNode; context: NodeContext; used: Set<string>; failure?: string }) {
  const { profile, telemetry } = context
  const stream = telemetry?.streams.find(s => s.node === node.id || node.kind === 'bus' && profile.device_id !== null && s.direction === 'virtual')
  const inputs = inputChannels(node), outputs = outputChannels(node)
  const input = !inputs && outputs > 0
  const processor = isProcessor(node)
  const boundBus = node.kind === 'bus' && profile.device_id !== null
  const internal = processor || node.kind === 'bus' && !boundBus
  const pending = 'pending' in node && node.pending
  const off = 'enabled' in node && !node.enabled
  const muted = 'muted' in node && node.muted
  const incoming = [...used].filter(id => id.startsWith('i')).length
  const outgoing = [...used].filter(id => id.startsWith('o')).length
  const wired = (!inputs || incoming > 0) && (!outputs || isAnalyzer(node) || boundBus || outgoing > 0)
  const channels = inputs && outputs && !isAnalyzer(node) && !boundBus ? `${incoming}/${inputs} → ${outgoing}/${outputs}` : inputs ? `${incoming}/${inputs}` : `${outgoing}/${outputs}`
  const endpointId = node.kind === 'bus' || node.kind === 'source' && node.source_kind === 'passthru' ? profile.device_id : 'virtual_device_id' in node ? node.virtual_device_id : undefined
  const deviceStatus = telemetry?.device_statuses.find(d => d.id === endpointId)
  const error = failure || stream?.error || (deviceStatus?.status === 'failed' || deviceStatus?.status === 'unavailable' ? deviceStatus.error : '')
  const connected = profile.enabled && !pending && !off && !error && wired && (internal || stream?.state === 'running')
  const stateLabel = error ? t('连接异常') : pending ? t('尚未配置') : off ? t('已停用') : !wired ? t('未接线') : !profile.enabled ? t('方案已停止') : connected ? t('已连接') : t('等待音频流')
  const connectionLabel = t('{state}：{channels}', { state: stateLabel, channels })
  const StateIcon = error ? CircleAlert : pending || !wired ? Unplug : muted ? VolumeX : connected ? Cable : Clock3
  const profileRate = profile.sample_rate ?? telemetry?.sample_rate
  const file = node.kind === 'source' ? node.file : undefined
  const recorder = node.kind === 'monitor' ? node.recorder : undefined
  const endpointRate = internal ? profileRate : file ? file.sample_rate : recorder ? recorder.sample_rate ?? (/\.opus$/i.test(recorder.path) ? 48000 : profileRate) : stream?.state === 'running' ? stream.sample_rate : undefined
  const from = input ? endpointRate : profileRate, to = input ? profileRate : endpointRate
  const converting = !!from && !!to && from !== to
  const knownRate = !!from && !!to
  const rateLabel = converting ? t('重采样：{from} → {to}', { from: rateText(from!), to: rateText(to!) }) : knownRate ? t('原生采样率：{rate}', { rate: rateText(endpointRate!) }) : t('采样率待协商')
  const RateIcon = converting ? ArrowRightLeft : knownRate ? internal ? Waves : CircleCheck : Clock3
  return <div className="node-indicators nodrag nopan">
    <HoverDetails label={rateLabel} trigger={<RateIcon size={11} />} className={`node-info-icon ${converting ? 'resampling' : knownRate ? 'native-rate' : ''}`} popupClassName="node-info-detail">
      {rateLabel}
    </HoverDetails>
    <HoverDetails label={t('节点状态 · {state}', { state: stateLabel })} trigger={<StateIcon size={11} />} className={`node-info-icon ${error ? 'connection-error' : connected && !muted ? 'connected' : ''}`} popupClassName="node-info-detail">
      {connectionLabel}
      {error && <p className="warning" role="status">{message(error)}</p>}
    </HoverDetails>
  </div>
}
