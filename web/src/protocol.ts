/** The engine's JSON payloads. Each request has one result or a transport-reported error. */
export type Template = 'voice' | 'swap' | 'push-to-talk' | 'clean-mic' | 'voice-ducking' | 'safe-game-audio' | 'full-voice-and-ducking'
export type NodeId = string
export type Position = { x: number; y: number }
/** Zero-based channels. A wire leaves the output side of `from` and enters the input side of `to`. */
export type Port = { node: NodeId; channel: number }
export type Wire = { from: Port; to: Port }
import type { NetworkSettings, NetworkEdit } from './NetworkNodes'
import type { Reading } from './Analyzer'
import type { Stage } from './stages'
export type { Stage } from './stages'
import type { FileSettings, RecorderSettings, MediaProgress, MediaCapabilities, MediaEdit } from './media'

interface Tile { id: NodeId; name: string; channels: number; position: Position | null }
interface DeviceSelection { uid: string; pending?: boolean; virtual_device_id?: number }
interface Fader { volume: number; muted: boolean }
export type NodeCategory = 'inputs' | 'outputs' | 'monitors' | 'network' | 'effects'
export type NodeRuntime = 'device_input' | 'device_output' | 'application_input' | 'system_input' | 'network_receive' | 'network_send' | 'stages' | 'analyzer'
export interface NodeParameter { id: string; name: string; unit: string; min: number; max: number; value: number; step: number }
interface NodeDefinition {
  category: NodeCategory; runtime: NodeRuntime; input_channels: number; output_channels: number
  stages: Stage[]; parameters: NodeParameter[]
}
export type CanvasNode =
  | (Tile & Fader & { kind: 'bus'; channel_names: string[] })
  | (Tile & Fader & DeviceSelection & { kind: 'source'; source_kind: 'device' | 'application' | 'passthru' | 'file' | 'system' | 'network'; network?: NetworkSettings; file?: FileSettings; enabled: boolean; format: string })
  | (Tile & Fader & DeviceSelection & { kind: 'monitor'; network?: NetworkSettings; recorder?: RecorderSettings; enabled: boolean; format: string })
  | (Tile & { kind: 'effect'; effect_kind: 'builtin' | 'extension' | 'vst3' | 'analyzer' | 'clap' | 'au'; plugin_id: string; bypass: boolean; stages: Stage[]; sidechain?: boolean; parameters?: { id: number; normalized: number }[] })
  | (Tile & Fader & NodeDefinition & Partial<DeviceSelection> & { kind: 'plugin'; plugin_id: string; enabled: boolean; bypass: boolean; format?: string; network?: NetworkSettings })

export interface Profile {
  id: number; name: string; enabled: boolean; sample_rate?: number; device_id: number | null
  output_clock?: string | null; clock_outputs?: { uid: string; name: string }[]
  nodes: CanvasNode[]; wires: Wire[]
}
export interface DeviceFormat { sample_rate: number; buffer_frames: number }
export interface VirtualDevice { id: number; name: string; enabled: boolean; channels: number; format: DeviceFormat; io_uid?: string }
export interface Status {
  revision: number; pid: number; active_id: number; profiles: Profile[]; devices: VirtualDevice[]
  publish: boolean; config_path: string; plugin_paths: string[]; extensions_dir: string
  windows_virtual_backend?: 'portcls' | 'uac2' | null
  presets?: string[]
  effect_presets?: { plugin_id: string; name: string }[]
  history?: { can_undo: boolean; can_redo: boolean }
  safety_backup?: string
}
export interface BackupStatus {
  directory: string; default_directory: string; automatic: boolean; keep: number
  items: { name: string; path: string; created_at: string; bytes: number }[]
  error: string | null
}
export interface BackupPreview {
  token: number; created_at: string | null; product_version: string | null
  profiles: { name: string; nodes: number }[]; devices: number; presets: number; effect_presets: number; plugin_paths: string[]
}
export interface PhysicalDevice { id: string; name: string; channels: number; sample_rate: number; is_default: boolean }
export interface AsioDriver { id: string; name: string }
export interface AsioChannels { input: string[]; output: string[] }
export type AsioProbe = { busy: true } | { busy: false; input: PhysicalDevice | null; output: PhysicalDevice | null; channel_names: AsioChannels }
export type LegacyIO = { busy: true } | { busy: false; inputs: PhysicalDevice[]; outputs: PhysicalDevice[] }
export interface AudioApplication { id: string; name: string; icon?: string | null }
export interface AudioApplications { applications: AudioApplication[]; application_capture_error?: string | null }
export interface ApplicationVolume { volume: number | null; muted: boolean | null; sessions: number; writable: boolean }
export interface IODevices extends AudioApplications {
  system_capture?: boolean; media?: MediaCapabilities; inputs: PhysicalDevice[]; outputs: PhysicalDevice[]; virtual_devices?: VirtualDevice[]
  asio_drivers?: AsioDriver[] | null
  legacy_io?: boolean
}

interface PluginEntry {
  id: string; name: string; stages: Stage[]
  vendor: string | null; bundle: string | null; class_id: string | null
  discovery: 'builtin' | 'manifest' | 'metadata' | 'bundle' | 'factory'
  can_insert: boolean; can_probe: boolean
}
export type Plugin = PluginEntry & ({ kind: 'builtin' | 'extension' | 'vst3' | 'analyzer' | 'clap' | 'au' } | (NodeDefinition & { kind: 'node' }))
/** Scan and probe start a background job. Poll plugins.list while busy. */
export interface PluginLibrary { busy: boolean; entries: Plugin[]; errors: string[]; default_paths: string[]; extensions_dir: string }
export interface PluginParameter { id: number; title: string; units: string; step_count: number; flags: number; normalized_value: number; plain_value: number }

export interface Level { peak: number; hold: number; mark: number; clip: number }
export interface ChannelStats { wave: [number, number][]; peak: number; rms: number; clips: number }
export interface StreamStats {
  media?: MediaProgress; node: NodeId | null; name: string; direction: 'source' | 'monitor' | 'virtual'
  state: 'idle' | 'starting' | 'running' | 'failed'; error: string; frames: number; dropouts: number; levels: Level[]
  asio_channels?: AsioChannels
  /** Negotiated sample rate and latest observed callback size. Null until observed. */
  sample_rate: number | null; buffer_frames: number | null; channels: number | null
}
export interface DeviceStatus { id: number; status: 'checking' | 'ready' | 'disabled' | 'unavailable' | 'failed'; error: string | null }
export interface ProfileRuntime { started_at_ms: number; elapsed_ms: number }
export type LatencyUnknown = 'stream-unavailable' | 'stream-not-ready' | 'stream-failed' | 'callback-unobserved' | 'processor-not-ready' | 'processor-failed' | 'plugin-latency-unreported' | 'effect-dependent-delay' | 'network-packets-unobserved' | 'remote-codec-latency-unreported'
export type LatencyExclusion = 'device-and-system-queues' | 'network-transit-and-remote-endpoint' | 'file-codec-and-storage' | 'effect-tail-and-frequency-dependent-phase'
export interface Latency {
  method: 'buffer-estimate'; status: 'idle' | 'estimated' | 'warming-up' | 'partial' | 'no-path'
  total_ms: number | null; known_ms: number | null
  input_ms: number; nodes_ms: number; output_ms: number; scheduling_ms: number
  path: NodeId[]; unknowns: { node: NodeId; reason: LatencyUnknown }[]; exclusions: LatencyExclusion[]
}
export interface Telemetry {
  profile_id: number; sample_rate: number; bin_frames: number; max_bins: number; frames: number; output_clock_active?: boolean
  channels: ChannelStats[]; bus: Level[]; streams: StreamStats[]; effect_errors: { node: NodeId; error: string }[]
  node_levels?: { node: NodeId; levels: Level[] }[]
  analyzers?: { node: NodeId; reading: Reading }[]
  device_statuses: DeviceStatus[]; adjustable_format: boolean
  driver_status?: Omit<DeviceStatus, 'id'> | null
  runtime?: ProfileRuntime | null; latency?: Latency
}
export interface Sync { revision: number; state: Status | null; telemetry: Telemetry }

/** Echo the revision of the state used to construct an edit. On conflict, sync before editing again. */
type Edit = { expected_revision: number }
type Target = { id: number }
export type NodePatch = Partial<Fader> & { enabled?: boolean; bypass?: boolean; stages?: Stage[] }
export type DevicePatch = Partial<Omit<VirtualDevice, 'id' | 'io_uid'>>

type Placed<T> = T extends { op: 'bus.add' | 'monitor.add' | 'source.add' | 'effect.add' | 'plugin.add' | 'recorder.add' | 'network.add' } ? T & { position?: Position } : T
export type EditRequest = Edit & Placed<
  | MediaEdit | NetworkEdit
  | { op: 'backup.restore'; token: number }
  | ({ op: 'source.add'; source_kind: 'system' } & Target)
  | { op: 'profile.create'; name?: string }
  | ({ op: 'profile.duplicate'; name?: string } & Target)
  | ({ op: 'profile.select' | 'profile.delete' | 'canvas.reset' } & Target)
  | ({ op: 'history.undo' | 'history.redo' } & Target)
  | ({ op: 'recording.start' | 'recording.stop' } & Target)
  | ({ op: 'preset.save'; name: string } & Target)
  | { op: 'preset.delete'; preset: string }
  | { op: 'preset.create'; preset: string; name?: string }
  | { op: 'preset.create'; template: Template; input?: string; application?: string; output?: string; name?: string }
  | ({ op: 'profile.rename'; name: string } & Target)
  | ({ op: 'profile.rate'; sample_rate: number } & Target)
  | ({ op: 'profile.clock'; uid: string | null } & Target)
  | ({ op: 'profile.bind'; device_id: number | null } & Target)
  | ({ op: 'bus.add' } & Target)
  | ({ op: 'device.select'; node: NodeId; uid: string } & Target)
  | ({ op: 'bus.resize'; channels: number } & Target)
  | ({ op: 'bus.channel.rename'; channel: number; name: string } & Target)
  | ({ op: 'bus.channel.remove'; channel: number } & Target)
  | ({ op: 'source.add'; source_kind: 'device' | 'application'; uid?: string } & Target)
  | ({ op: 'source.add'; source_kind: 'passthru' } & Target)
  | ({ op: 'monitor.add'; uid?: string } & Target)
  | ({ op: 'effect.add'; plugin_id: string; channels?: number; insert_before_bus?: boolean } & Target)
  | ({ op: 'effect.parameter'; node: NodeId; parameter: number; normalized: number } & Target)
  | ({ op: 'plugin.add'; plugin_id: string } & Target)
  | ({ op: 'plugin.parameter'; node: NodeId; parameter: string; value: number } & Target)
  | ({ op: 'effect.preset.save' | 'effect.preset.delete' | 'effect.preset.apply'; node: NodeId; name: string } & Target)
  | ({ op: 'effect.preset.factory'; node: NodeId } & Target)
  | ({ op: 'node.update'; node: NodeId; patch: NodePatch } & Target)
  | ({ op: 'node.move'; node: NodeId; position: Position } & Target)
  | ({ op: 'node.remove'; node: NodeId } & Target)
  | ({ op: 'application.route'; node: NodeId; output: NodeId } & Target)
  | ({ op: 'wire.connect' | 'wire.disconnect'; from: Port; to: Port } & Target)
  | { op: 'device.create'; patch?: DevicePatch }
  | ({ op: 'device.update'; patch: DevicePatch } & Target)
  | ({ op: 'device.delete' } & Target)
  | { op: 'plugins.path.add' | 'plugins.path.remove'; path: string }
>

export type EngineRequest =
  | EditRequest
  | { op: 'status' | 'io.list' | 'plugins.list' | 'plugins.scan' }
  | { op: 'plugins.probe'; plugin_id: string }
  | { op: 'device.volume'; id: number; node: NodeId; volume?: number }
  | { op: 'io.asio'; uid: string }
  | { op: 'io.legacy'; refresh?: boolean }
  | { op: 'io.applications' }
  | { op: 'application.volume'; uid: string; volume?: number; muted?: boolean }
  | { op: 'effect.parameters'; id: number; node: NodeId }
  | { op: 'sync'; revision?: number; profile_id?: number }
  | { op: 'profile.start' | 'profile.stop'; id: number; expected_revision?: number }
  | { op: 'quit'; expected_revision?: number }
  | { op: 'backup.status' | 'backup.create' }
  | { op: 'backup.configure'; directory: string | null; automatic: boolean; keep: number }
  | { op: 'backup.inspect'; path: string }

/** Only select/create/duplicate (or deleting the selection) change active_id.
 * Mutations return the committed Status; quit also waits for audio and HAL release. */
type OpResult<Op extends EngineRequest['op']> = Op extends 'sync' ? Sync
  : Op extends 'backup.status' | 'backup.configure' ? BackupStatus
  : Op extends 'backup.create' ? { path: string; status: BackupStatus }
  : Op extends 'backup.inspect' ? BackupPreview
  : Op extends 'io.list' ? IODevices
  : Op extends 'io.asio' ? AsioProbe
  : Op extends 'io.legacy' ? LegacyIO
  : Op extends 'io.applications' ? AudioApplications
  : Op extends 'application.volume' ? ApplicationVolume
  : Op extends 'device.volume' ? { value: number | null; writable: boolean }
  : Op extends 'effect.parameters' ? { busy: boolean; parameters: PluginParameter[] }
  : Op extends 'plugins.list' | 'plugins.scan' | 'plugins.probe' ? PluginLibrary
  : Status
export type ResultFor<R extends EngineRequest> = OpResult<R['op']>
