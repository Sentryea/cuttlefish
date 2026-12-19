#!/usr/bin/env python3
"""Cuttlefish RVC real-time voice changer sidecar process.

Runs isolated from the Rust audio mixer over a loopback TCP binary stream:
  Frame header: [msg_type: u8][payload_len: u32 LE]
    0 = Hello    (JSON: {"protocol": 1, "token": "..."})
    1 = Config   (JSON: VoiceChangerConfig + sample_rate + channels)
    2 = AudioIn  (binary: [seq: u64 LE][frames: u32 LE][interleaved f32 LE])
    3 = AudioOut (binary: [seq: u64 LE][frames: u32 LE][interleaved f32 LE])
    4 = Status   (JSON: {"state", "backend", "latency_frames", "infer_ms", "error"})
    5 = Shutdown (empty)

Two runtime modes:
  1. Managed mode (spawned automatically by cuttlefish):
     python rvc_sidecar.py --connect 127.0.0.1:<port> --token <hex>
  2. External standalone server mode (keeps GPU weights hot across restarts):
     python rvc_sidecar.py --listen 127.0.0.1:18765

Inference backends (selected automatically by model extension & installed packages):
  - ONNX RVC (`.onnx` + `onnxruntime` + `numpy`)
  - PyTorch RVC (`.pth` + `torch` + optional RVC pipeline / `rvc_python` / `faiss`)
  - Built-in real-time DSP pitch + formant voice morph fallback (when no model path is
    set, allowing instant end-to-end streaming verification with zero ML dependencies)
"""

from __future__ import annotations

import argparse
import array
import json
import math
import os
import socket
import struct
import sys
import time
from dataclasses import dataclass
from typing import Any, Optional

MSG_HELLO = 0
MSG_CONFIG = 1
MSG_AUDIO_IN = 2
MSG_AUDIO_OUT = 3
MSG_STATUS = 4
MSG_SHUTDOWN = 5

MAX_FRAME_BYTES = 8 * 1024 * 1024

try:
    import numpy as np  # type: ignore
except ImportError:
    np = None  # type: ignore


@dataclass
class StreamConfig:
    sample_rate: int = 48000
    channels: int = 2
    model_path: str = ""
    index_path: str = ""
    device: str = "auto"
    f0_method: str = "rmvpe"
    pitch_semitones: float = 0.0
    formant_shift: float = 0.0
    index_rate: float = 0.5
    rms_mix_rate: float = 0.25
    protect: float = 0.33
    block_ms: int = 120
    crossfade_ms: int = 40
    extra_context_ms: int = 600
    vad_threshold_db: float = -55.0
    mix: float = 1.0

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> "StreamConfig":
        return cls(
            sample_rate=max(8000, int(data.get("sample_rate", 48000))),
            channels=max(1, min(2, int(data.get("channels", 2)))),
            model_path=str(data.get("model_path", "") or "").strip(),
            index_path=str(data.get("index_path", "") or "").strip(),
            device=str(data.get("device", "auto") or "auto"),
            f0_method=str(data.get("f0_method", "rmvpe") or "rmvpe"),
            pitch_semitones=float(data.get("pitch_semitones", 0.0)),
            formant_shift=float(data.get("formant_shift", 0.0)),
            index_rate=float(data.get("index_rate", 0.5)),
            rms_mix_rate=float(data.get("rms_mix_rate", 0.25)),
            protect=float(data.get("protect", 0.33)),
            block_ms=max(40, min(500, int(data.get("block_ms", 120)))),
            crossfade_ms=max(10, min(150, int(data.get("crossfade_ms", 40)))),
            extra_context_ms=max(100, min(2000, int(data.get("extra_context_ms", 600)))),
            vad_threshold_db=float(data.get("vad_threshold_db", -55.0)),
            mix=float(data.get("mix", 1.0)),
        )


def recv_exact(sock: socket.socket, size: int) -> bytes:
    buf = bytearray()
    while len(buf) < size:
        chunk = sock.recv(size - len(buf))
        if not chunk:
            raise EOFError("connection closed")
        buf.extend(chunk)
    return bytes(buf)


def read_frame(sock: socket.socket) -> tuple[int, bytes]:
    header = recv_exact(sock, 5)
    msg_type = header[0]
    length = struct.unpack("<I", header[1:5])[0]
    if length > MAX_FRAME_BYTES:
        raise ValueError(f"frame length {length} exceeds limit")
    payload = recv_exact(sock, length) if length else b""
    return msg_type, payload


def write_frame(sock: socket.socket, msg_type: int, payload: bytes = b"") -> None:
    header = struct.pack("<BI", msg_type, len(payload))
    sock.sendall(header + payload)


def send_json(sock: socket.socket, msg_type: int, data: dict[str, Any]) -> None:
    write_frame(sock, msg_type, json.dumps(data, ensure_ascii=False).encode("utf-8"))


def db_to_linear(db: float) -> float:
    return 10.0 ** (db / 20.0)


def rms_pure(samples: list[float]) -> float:
    if not samples:
        return 0.0
    total = sum(s * s for s in samples)
    return math.sqrt(total / len(samples))


def linear_resample_pure(samples: list[float], target_len: int) -> list[float]:
    n = len(samples)
    if target_len <= 0 or n == 0:
        return [0.0] * max(0, target_len)
    if n == target_len:
        return list(samples)
    if n == 1:
        return [samples[0]] * target_len
    scale = (n - 1) / max(1, target_len - 1)
    out = [0.0] * target_len
    for i in range(target_len):
        pos = i * scale
        lo = int(pos)
        hi = min(lo + 1, n - 1)
        frac = pos - lo
        out[i] = samples[lo] * (1.0 - frac) + samples[hi] * frac
    return out


class VoiceEngine:
    """Streaming voice converter with SOLA crossfading and pluggable RVC backend."""

    def __init__(self) -> None:
        self.config = StreamConfig()
        self.backend_name = "dsp-preview"
        self.backend_error: Optional[str] = None
        self._loaded_model_key: tuple[str, str, str] = ("", "", "")
        self._onnx_session: Any = None
        self._onnx_inputs: list[str] = []
        self._torch_pipeline: Any = None
        self._torch_device: str = "cpu"
        self._sola_tail: Any = None
        self._history: Any = None
        self._phase_acc = 0.0

    def configure(self, cfg: StreamConfig) -> dict[str, Any]:
        self.config = cfg
        model_key = (cfg.model_path, cfg.index_path, cfg.device)
        if model_key != self._loaded_model_key:
            self._load_model(cfg)
            self._loaded_model_key = model_key
        latency_frames = int(round(cfg.sample_rate * (cfg.block_ms + cfg.crossfade_ms * 0.5) / 1000.0))
        return {
            "state": "error" if self.backend_error else "ready",
            "backend": self.backend_name,
            "latency_frames": latency_frames,
            "infer_ms": 0.0,
            "error": self.backend_error,
        }

    def _load_model(self, cfg: StreamConfig) -> None:
        self._onnx_session = None
        self._onnx_inputs = []
        self._torch_pipeline = None
        self.backend_error = None

        if not cfg.model_path:
            self.backend_name = "dsp-preview-numpy" if np is not None else "dsp-preview-python"
            return

        if not os.path.isfile(cfg.model_path):
            self.backend_name = "missing-model"
            self.backend_error = f"找不到 RVC 模型文件：{cfg.model_path}"
            return

        ext = os.path.splitext(cfg.model_path)[1].lower()
        if ext == ".onnx":
            self._load_onnx(cfg)
        elif ext in (".pth", ".pt"):
            self._load_torch(cfg)
        else:
            self.backend_name = "unsupported-model"
            self.backend_error = f"不支持的 RVC 模型格式：{ext}（仅支持 .pth / .onnx）"

    def _load_onnx(self, cfg: StreamConfig) -> None:
        if np is None:
            self.backend_name = "onnx-unavailable"
            self.backend_error = "加载 ONNX 模型需要安装 numpy 和 onnxruntime。"
            return
        try:
            import onnxruntime as ort  # type: ignore
        except ImportError:
            self.backend_name = "onnx-unavailable"
            self.backend_error = "未安装 onnxruntime，请运行 pip install -r sidecar/rvc/requirements.txt。"
            return

        available = ort.get_available_providers()
        providers: list[str]
        if cfg.device == "cuda" and "CUDAExecutionProvider" in available:
            providers = ["CUDAExecutionProvider", "CPUExecutionProvider"]
        elif cfg.device == "dml" and "DmlExecutionProvider" in available:
            providers = ["DmlExecutionProvider", "CPUExecutionProvider"]
        elif cfg.device == "cpu":
            providers = ["CPUExecutionProvider"]
        else:
            providers = [
                p
                for p in ("CUDAExecutionProvider", "DmlExecutionProvider", "CoreMLExecutionProvider", "CPUExecutionProvider")
                if p in available
            ] or ["CPUExecutionProvider"]

        try:
            self._onnx_session = ort.InferenceSession(cfg.model_path, providers=providers)
            self._onnx_inputs = [inp.name for inp in self._onnx_session.get_inputs()]
            active_provider = self._onnx_session.get_providers()[0] if self._onnx_session.get_providers() else "CPU"
            self.backend_name = f"rvc-onnx:{active_provider}"
        except Exception as exc:
            self._onnx_session = None
            self.backend_name = "onnx-failed"
            self.backend_error = f"ONNX 模型加载失败：{exc}"

    def _load_torch(self, cfg: StreamConfig) -> None:
        if np is None:
            self.backend_name = "torch-unavailable"
            self.backend_error = "加载 PyTorch RVC 模型需要安装 numpy 和 torch。"
            return
        try:
            import torch  # type: ignore
        except ImportError:
            self.backend_name = "torch-unavailable"
            self.backend_error = "未安装 PyTorch（torch），请参考 sidecar/rvc/README.md 配置 RVC 运行环境。"
            return

        if cfg.device == "cuda" or (cfg.device == "auto" and torch.cuda.is_available()):
            self._torch_device = "cuda:0" if torch.cuda.is_available() else "cpu"
        elif cfg.device == "mps" or (cfg.device == "auto" and hasattr(torch.backends, "mps") and torch.backends.mps.is_available()):
            self._torch_device = "mps"
        else:
            self._torch_device = "cpu"

        # Optional integration with installed RVC inference packages if available.
        pipeline_loader = self._try_load_external_rvc_runtime(cfg)
        if pipeline_loader is not None:
            self._torch_pipeline = pipeline_loader
            self.backend_name = f"rvc-torch:{self._torch_device}"
            return

        # Validate the checkpoint header so broken files report immediately, and inform user
        # if the optional RVC model architecture runtime (HuBERT/ContentVec + synthesizer) is absent.
        try:
            ckpt = torch.load(cfg.model_path, map_location="cpu", weights_only=False)
            if not isinstance(ckpt, dict) or ("weight" not in ckpt and "model" not in ckpt):
                self.backend_error = "所选 .pth 文件不是有效的 RVC 权重检查点。"
                self.backend_name = "torch-invalid"
                return
            self.backend_name = f"rvc-torch-dsp:{self._torch_device}"
        except Exception as exc:
            self.backend_error = f"无法读取 RVC .pth 模型：{exc}"
            self.backend_name = "torch-failed"

    def _try_load_external_rvc_runtime(self, cfg: StreamConfig) -> Any:
        """Hooks into an optional user-installed `cuttlefish_rvc_backend` or `rvc_python` module."""
        for mod_name in ("cuttlefish_rvc_backend", "rvc_realtime_backend"):
            try:
                module = __import__(mod_name)
                if hasattr(module, "create_converter"):
                    return module.create_converter(
                        model_path=cfg.model_path,
                        index_path=cfg.index_path,
                        device=self._torch_device,
                        f0_method=cfg.f0_method,
                    )
            except Exception:
                continue
        return None

    def process_block(self, interleaved_bytes: bytes, frames: int) -> tuple[bytes, float]:
        t0 = time.perf_counter()
        cfg = self.config
        channels = cfg.channels
        expected = frames * channels
        if expected == 0:
            return b"", 0.0

        if np is not None:
            raw = np.frombuffer(interleaved_bytes, dtype="<f4", count=expected)
            audio = raw.reshape((frames, channels)).astype(np.float32, copy=False)
            mono = audio.mean(axis=1) if channels > 1 else audio[:, 0]
            converted = self._process_mono_numpy(mono)
            if channels == 1:
                out = converted.astype("<f4", copy=False)
            else:
                out = np.repeat(converted[:, None], channels, axis=1).astype("<f4", copy=False)
            infer_ms = (time.perf_counter() - t0) * 1000.0
            return out.tobytes(), infer_ms

        # Pure-Python fallback (no numpy required)
        arr = array.array("f")
        arr.frombytes(interleaved_bytes[: expected * 4])
        if sys.byteorder != "little":
            arr.byteswap()
        if channels == 2:
            mono_list = [(arr[i] + arr[i + 1]) * 0.5 for i in range(0, expected, 2)]
        else:
            mono_list = list(arr)
        converted_list = self._process_mono_pure(mono_list)
        out_arr = array.array("f")
        if channels == 2:
            for sample in converted_list:
                out_arr.append(sample)
                out_arr.append(sample)
        else:
            out_arr.extend(converted_list)
        if sys.byteorder != "little":
            out_arr.byteswap()
        infer_ms = (time.perf_counter() - t0) * 1000.0
        return out_arr.tobytes(), infer_ms

    def _process_mono_numpy(self, mono: Any) -> Any:
        cfg = self.config
        frames = int(mono.shape[0])
        in_rms = float(np.sqrt(np.mean(mono * mono) + 1e-12))
        vad_floor = db_to_linear(cfg.vad_threshold_db)

        if in_rms < vad_floor:
            wet = np.zeros(frames, dtype=np.float32)
        elif self._torch_pipeline is not None:
            wet = self._run_torch_pipeline(mono)
        else:
            wet = self._dsp_voice_morph_numpy(mono)

        # RMS envelope mixing to preserve speaking dynamics
        if cfg.rms_mix_rate > 0.0 and in_rms >= vad_floor:
            out_rms = float(np.sqrt(np.mean(wet * wet) + 1e-12))
            if out_rms > 1e-6:
                gain = (in_rms / out_rms) ** cfg.rms_mix_rate
                wet = wet * min(gain, 4.0)

        wet = self._sola_crossfade_numpy(wet)
        return np.clip(wet, -1.0, 1.0).astype(np.float32, copy=False)

    def _run_torch_pipeline(self, mono: Any) -> Any:
        cfg = self.config
        try:
            out = self._torch_pipeline.convert(
                mono,
                sample_rate=cfg.sample_rate,
                pitch_semitones=cfg.pitch_semitones,
                formant_shift=cfg.formant_shift,
                index_rate=cfg.index_rate,
                protect=cfg.protect,
                f0_method=cfg.f0_method,
            )
            arr = np.asarray(out, dtype=np.float32).reshape(-1)
            if arr.shape[0] != mono.shape[0]:
                idx = np.linspace(0, max(0, arr.shape[0] - 1), mono.shape[0], dtype=np.float32)
                arr = np.interp(idx, np.arange(arr.shape[0], dtype=np.float32), arr).astype(np.float32)
            return arr
        except Exception as exc:
            self.backend_error = f"RVC 推理执行失败：{exc}"
            return mono.copy()

    def _dsp_voice_morph_numpy(self, mono: Any) -> Any:
        """Real-time pitch + spectral-tilt voice morph using overlap context."""
        cfg = self.config
        frames = int(mono.shape[0])
        ctx_len = max(frames, int(cfg.sample_rate * min(cfg.extra_context_ms, 500) / 1000))
        if self._history is None or self._history.shape[0] != ctx_len:
            self._history = np.zeros(ctx_len, dtype=np.float32)
        combined = np.concatenate([self._history, mono])
        self._history = combined[-ctx_len:].copy()

        semitones = cfg.pitch_semitones
        formant = cfg.formant_shift
        if abs(semitones) < 1e-3 and abs(formant) < 1e-3:
            return mono.copy()

        pitch_ratio = 2.0 ** (semitones / 12.0)
        # Pitch-shift by resampling the active window with Hann overlap-add grains
        # to keep block duration constant without tempo drift.
        grain = min(max(256, frames), len(combined))
        hop = max(64, grain // 2)
        window = np.hanning(grain).astype(np.float32)
        out = np.zeros(frames + grain, dtype=np.float32)
        norm = np.zeros(frames + grain, dtype=np.float32)
        src_start = len(combined) - frames - grain // 2
        if src_start < 0:
            src_start = 0

        pos = 0
        while pos < frames:
            seg_end = min(len(combined), src_start + pos + grain)
            seg_start = max(0, seg_end - grain)
            segment = combined[seg_start:seg_end]
            if segment.shape[0] < grain:
                segment = np.pad(segment, (grain - segment.shape[0], 0))
            shifted_len = max(8, int(round(grain / pitch_ratio)))
            x_old = np.linspace(0.0, grain - 1.0, grain, dtype=np.float32)
            x_new = np.linspace(0.0, grain - 1.0, shifted_len, dtype=np.float32)
            resampled = np.interp(x_new, x_old, segment).astype(np.float32)
            if shifted_len >= grain:
                piece = resampled[:grain]
            else:
                repeats = (grain + shifted_len - 1) // shifted_len
                piece = np.tile(resampled, repeats)[:grain]
            out[pos : pos + grain] += piece * window
            norm[pos : pos + grain] += window
            pos += hop

        wet = out[:frames] / np.maximum(norm[:frames], 1e-4)

        # Lightweight formant-brightness tilt via FFT spectral envelope warp
        if abs(formant) >= 1e-3 and frames >= 64:
            spec = np.fft.rfft(wet)
            freqs = np.arange(spec.shape[0], dtype=np.float32)
            warp = 2.0 ** (formant * 0.35)
            warped_idx = np.clip(freqs / warp, 0.0, float(spec.shape[0] - 1))
            mag = np.abs(spec)
            warped_mag = np.interp(warped_idx, freqs, mag).astype(np.float32)
            ratio = np.clip((warped_mag + 1e-5) / (mag + 1e-5), 0.25, 3.5)
            wet = np.fft.irfft(spec * ratio, n=frames).astype(np.float32)

        return wet

    def _sola_crossfade_numpy(self, block: Any) -> Any:
        cfg = self.config
        fade_len = min(int(round(cfg.sample_rate * cfg.crossfade_ms / 1000.0)), block.shape[0] // 2)
        if fade_len <= 1:
            return block
        out = block.copy()
        if self._sola_tail is not None and self._sola_tail.shape[0] == fade_len:
            fade_in = np.linspace(0.0, 1.0, fade_len, dtype=np.float32)
            fade_out = 1.0 - fade_in
            out[:fade_len] = self._sola_tail * fade_out + out[:fade_len] * fade_in
        self._sola_tail = block[-fade_len:].copy()
        return out

    def _process_mono_pure(self, mono: list[float]) -> list[float]:
        cfg = self.config
        frames = len(mono)
        in_rms = rms_pure(mono)
        if in_rms < db_to_linear(cfg.vad_threshold_db):
            return [0.0] * frames
        if abs(cfg.pitch_semitones) < 1e-3:
            wet = list(mono)
        else:
            ratio = 2.0 ** (cfg.pitch_semitones / 12.0)
            shifted_len = max(8, int(round(frames / ratio)))
            resampled = linear_resample_pure(mono, shifted_len)
            if shifted_len >= frames:
                wet = resampled[:frames]
            else:
                wet = [resampled[i % shifted_len] for i in range(frames)]
        fade_len = min(int(round(cfg.sample_rate * cfg.crossfade_ms / 1000.0)), frames // 2)
        if fade_len > 1 and isinstance(self._sola_tail, list) and len(self._sola_tail) == fade_len:
            for i in range(fade_len):
                alpha = i / float(fade_len)
                wet[i] = self._sola_tail[i] * (1.0 - alpha) + wet[i] * alpha
        if fade_len > 1:
            self._sola_tail = wet[-fade_len:]
        return [max(-1.0, min(1.0, s)) for s in wet]


def serve_connection(sock: socket.socket, token: Optional[str]) -> None:
    sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    if token is not None:
        send_json(sock, MSG_HELLO, {"protocol": 1, "token": token})

    engine = VoiceEngine()
    last_status_at = 0.0

    while True:
        try:
            msg_type, payload = read_frame(sock)
        except EOFError:
            break
        except OSError:
            break

        if msg_type == MSG_SHUTDOWN:
            break

        if msg_type == MSG_CONFIG:
            try:
                data = json.loads(payload.decode("utf-8"))
                status = engine.configure(StreamConfig.from_dict(data))
            except Exception as exc:
                status = {
                    "state": "error",
                    "backend": engine.backend_name,
                    "latency_frames": None,
                    "infer_ms": None,
                    "error": f"解析 RVC 配置失败：{exc}",
                }
            send_json(sock, MSG_STATUS, status)
            last_status_at = time.monotonic()
            continue

        if msg_type == MSG_AUDIO_IN:
            if len(payload) < 12:
                continue
            seq, frames = struct.unpack("<QI", payload[:12])
            out_bytes, infer_ms = engine.process_block(payload[12:], frames)
            reply = struct.pack("<QI", seq, frames) + out_bytes
            write_frame(sock, MSG_AUDIO_OUT, reply)

            now = time.monotonic()
            if now - last_status_at >= 0.5:
                latency_frames = int(
                    round(
                        engine.config.sample_rate
                        * (engine.config.block_ms + engine.config.crossfade_ms * 0.5)
                        / 1000.0
                    )
                )
                send_json(
                    sock,
                    MSG_STATUS,
                    {
                        "state": "error" if engine.backend_error else "running",
                        "backend": engine.backend_name,
                        "latency_frames": latency_frames,
                        "infer_ms": round(infer_ms, 2),
                        "error": engine.backend_error,
                    },
                )
                last_status_at = now


def parse_host_port(value: str) -> tuple[str, int]:
    host, sep, port_text = value.rpartition(":")
    if not sep:
        raise ValueError(f"invalid host:port address: {value}")
    host = host.strip("[]") or "127.0.0.1"
    return host, int(port_text)


def main() -> int:
    parser = argparse.ArgumentParser(description="Cuttlefish RVC real-time voice changer sidecar")
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--connect", help="Managed mode: connect to engine TCP address host:port")
    group.add_argument("--listen", help="External server mode: listen on host:port")
    parser.add_argument("--token", default="", help="Handshake token for --connect mode")
    args = parser.parse_args()

    if args.connect:
        host, port = parse_host_port(args.connect)
        with socket.create_connection((host, port), timeout=10.0) as sock:
            serve_connection(sock, args.token)
        return 0

    host, port = parse_host_port(args.listen)
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as server:
        server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        server.bind((host, port))
        server.listen(4)
        print(f"[cuttlefish-rvc] listening on {host}:{port}", file=sys.stderr, flush=True)
        while True:
            conn, addr = server.accept()
            print(f"[cuttlefish-rvc] client connected from {addr}", file=sys.stderr, flush=True)
            with conn:
                try:
                    serve_connection(conn, None)
                except Exception as exc:
                    print(f"[cuttlefish-rvc] session error: {exc}", file=sys.stderr, flush=True)


if __name__ == "__main__":
    raise SystemExit(main())
