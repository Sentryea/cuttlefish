export type BandGains = [number, number, number, number, number, number, number, number, number, number]

/** Externally tagged Stage values used by the engine and node.update. */
export type Stage =
  | { HighPass: { hz: number } }
  | { PeakEq: { hz: number; db: number; q: number } }
  | { Gain: { db: number } }
  | { Mute: { muted: boolean } }
  | { ChannelBalance: { left_gain_db: number; right_gain_db: number } }
  | { GraphicEq: { gains_db: BandGains } }
  | { NoiseSuppressor: { attenuation_limit_db: number } }
  | { Compressor: { threshold_db: number; ratio: number; attack_ms: number; release_ms: number; knee_db: number; makeup_db: number } }
  | { Limiter: { ceiling_db: number; lookahead_ms: number; release_ms: number } }
  | { NoiseGate: { threshold_db: number; range_db: number; attack_ms: number; hold_ms: number; release_ms: number } }
  | { Delay: { time_ms: number; feedback: number; mix: number } }
  | { Reverb: { room_size: number; damping: number; width: number; mix: number } }
  | { Saturator: { threshold_db: number; drive_db: number } }
  | { DeEsser: { frequency: number; threshold_db: number; ratio: number } }
  | { Declick: { sensitivity: number; max_width_ms: number } }
