/** Persisted node settings. Current playback position belongs to stream telemetry. */
export type FileSettings = {
  path: string; paused: boolean; looped: boolean; position_ms: number; duration_ms: number | null; sample_rate?: number
}
export type WavEncoding = 'pcm16' | 'pcm24' | 'float32'
export type RecordingMode = 'complete' | 'recent' | 'segmented'
export type RecordingPolicy = { mode: RecordingMode; seconds: number }
export type RecorderSettings = { path: string; wav_encoding: WavEncoding; append: boolean; sample_rate: number | null; timestamped: boolean; policy: RecordingPolicy }
type RecordingOptions = { wav_encoding?: WavEncoding; append?: boolean; sample_rate?: number | null; timestamped?: boolean; policy?: RecordingPolicy }
export type MediaEdit =
  | { op: 'source.add'; id: number; source_kind: 'file'; path: string; paused?: boolean; looped?: boolean }
  | ({ op: 'recorder.add'; id: number; path: string; channels?: number } & RecordingOptions)
  | { op: 'media.transport'; id: number; node: string; paused?: boolean; looped?: boolean; position_ms?: number }
  | ({ op: 'recorder.path'; id: number; node: string; path: string } & RecordingOptions)
export type MediaCapabilities = { ffmpeg: boolean; ffprobe: boolean; recording_directory?: string | null }
export type MediaProgress = { position_ms: number; ended: boolean; recording?: 'starting' | 'recording' | 'finalizing' | 'saved' | 'failed'; recording_path?: string; saved_files?: number }
