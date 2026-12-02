/** The engine's JSON payloads. Each request has one result or a transport-reported error. */
export type NodeId = string
export type Position = { x: number; y: number }
/** Zero-based channels. A wire leaves the output side of `from` and enters the input side of `to`. */
export type Port = { node: NodeId; channel: number }
export type Wire = { from: Port; to: Port }
export type Stage =
  | { HighPass: { hz: number } }
  | { PeakEq: { hz: number; db: number; q: number } }
  | { Gain: { db: number } }

interface Tile { id: NodeId; name: string; channels: number; position: Position | null }
interface Fader { volume: number; muted: boolean }
export type CanvasNode =
  | (Tile & Fader & { kind: 'bus'; channel_names: string[] })
  | (Tile & Fader & { kind: 'source'; source_kind: 'device' | 'application' | 'passthru'; uid: string; enabled: boolean; format: string })
  | (Tile & Fader & { kind: 'monitor'; uid: string; enabled: boolean; format: string })
  | (Tile & { kind: 'effect'; effect_kind: 'builtin' | 'extension' | 'vst3'; plugin_id: string; bypass: boolean; stages: Stage[] })

export interface Profile {
  id: number; name: string; enabled: boolean; device_id: number | null
  nodes: CanvasNode[]; wires: Wire[]
}
export interface DeviceFormat { sample_rate: number; buffer_frames: number }
export interface VirtualDevice { id: number; name: string; enabled: boolean; channels: number; format: DeviceFormat }
export interface Status {
  revision: number; pid: number; active_id: number; profiles: Profile[]; devices: VirtualDevice[]
  publish: boolean; config_path: string; plugin_paths: string[]; extensions_dir: string
}
export interface PhysicalDevice { id: string; name: string; channels: number; sample_rate: number; is_default: boolean }
export interface IODevices { inputs: PhysicalDevice[]; outputs: PhysicalDevice[]; applications: { id: string; name: string }[] }

export interface Plugin {
  id: string; name: string; kind: 'builtin' | 'extension' | 'vst3'; stages: Stage[]
  vendor: string | null; bundle: string | null; class_id: string | null
  discovery: 'builtin' | 'manifest' | 'metadata' | 'bundle' | 'factory'
  can_insert: boolean; can_probe: boolean
}
/** Scan and probe start a background job. Poll plugins.list while busy. */
export interface PluginLibrary { busy: boolean; entries: Plugin[]; errors: string[]; default_paths: string[]; extensions_dir: string }

export interface Level { peak: number; hold: number; mark: number; clip: number }
export interface ChannelStats { wave: [number, number][]; peak: number; rms: number; clips: number }
export interface StreamStats {
  node: NodeId | null; name: string; direction: 'source' | 'monitor' | 'virtual'
  state: 'idle' | 'running' | 'failed'; error: string; frames: number; dropouts: number; levels: Level[]
  /** Negotiated sample rate and latest observed callback size. Null until observed. */
  sample_rate: number | null; buffer_frames: number | null; channels: number | null
}
export interface DeviceStatus { id: number; status: 'checking' | 'ready' | 'disabled' | 'unavailable' | 'failed'; error: string | null }
export interface Telemetry {
  profile_id: number; sample_rate: number; bin_frames: number; max_bins: number; frames: number
  channels: ChannelStats[]; bus: Level[]; streams: StreamStats[]; effect_errors: { node: NodeId; error: string }[]
  device_statuses: DeviceStatus[]; adjustable_format: boolean
}
export interface Sync { revision: number; state: Status | null; telemetry: Telemetry }

/** Echo the revision of the state used to construct an edit. On conflict, sync before editing again. */
type Edit = { expected_revision: number }
type Target = { id: number }
export type NodePatch = Partial<Fader> & { enabled?: boolean; bypass?: boolean; stages?: Stage[] }
export type DevicePatch = Partial<Omit<VirtualDevice, 'id'>>

export type EditRequest = Edit & (
  | { op: 'profile.create'; name?: string }
  | ({ op: 'profile.duplicate'; name?: string } & Target)
  | ({ op: 'profile.select' | 'profile.delete' | 'canvas.reset' } & Target)
  | ({ op: 'profile.rename'; name: string } & Target)
  | ({ op: 'profile.bind'; device_id: number | null } & Target)
  | ({ op: 'bus.resize'; channels: number } & Target)
  | ({ op: 'bus.channel.rename'; channel: number; name: string } & Target)
  | ({ op: 'bus.channel.remove'; channel: number } & Target)
  | ({ op: 'source.add'; source_kind: 'device' | 'application'; uid: string } & Target)
  | ({ op: 'source.add'; source_kind: 'passthru' } & Target)
  | ({ op: 'monitor.add'; uid: string } & Target)
  | ({ op: 'effect.add'; plugin_id: string; channels?: number; insert_before_bus?: boolean } & Target)
  | ({ op: 'node.update'; node: NodeId; patch: NodePatch } & Target)
  | ({ op: 'node.move'; node: NodeId; position: Position } & Target)
  | ({ op: 'node.remove'; node: NodeId } & Target)
  | ({ op: 'wire.connect' | 'wire.disconnect'; from: Port; to: Port } & Target)
  | { op: 'device.create'; patch?: DevicePatch }
  | ({ op: 'device.update'; patch: DevicePatch } & Target)
  | ({ op: 'device.delete' } & Target)
  | { op: 'plugins.path.add' | 'plugins.path.remove'; path: string }
)

export type EngineRequest =
  | EditRequest
  | { op: 'status' | 'io.list' | 'plugins.list' | 'plugins.scan' }
  | { op: 'plugins.probe'; plugin_id: string }
  | { op: 'sync'; revision?: number; profile_id?: number }
  | { op: 'profile.start' | 'profile.stop'; id: number; expected_revision?: number }
  | { op: 'quit'; expected_revision?: number }

/** Only select/create/duplicate (or deleting the selection) change active_id.
 * Mutations return the committed Status; quit also waits for audio and HAL release. */
type OpResult<Op extends EngineRequest['op']> = Op extends 'sync' ? Sync
  : Op extends 'io.list' ? IODevices
  : Op extends 'plugins.list' | 'plugins.scan' | 'plugins.probe' ? PluginLibrary
  : Status
export type ResultFor<R extends EngineRequest> = OpResult<R['op']>
