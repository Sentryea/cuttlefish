# Cuttlefish RVC 实时变声 Sidecar

`sidecar/rvc/rvc_sidecar.py` 是 cuttlefish 的独立实时变声处理进程。它与 Rust 音频引擎隔离运行，通过本机回环 TCP 二进制帧流收发音频块，避免 Python GC、模型加载或 GPU 推理抖动阻塞实时混音线程。

## 运行模式

1. **托管进程模式（默认，`managed`）**
   - 在画布添加「RVC 实时变声」节点并启动方案时，引擎自动绑定随机回环端口并拉起 `rvc_sidecar.py --connect 127.0.0.1:<port> --token <hex>`。
   - 节点旁通、删除或方案停止时，引擎发送 `Shutdown` 帧并回收子进程。

2. **外部常驻服务模式（`external`）**
   - 适合在独立 Conda/venv 环境中常驻加载大模型（切方案不重复加载权重）：
     ```bash
     python sidecar/rvc/rvc_sidecar.py --listen 127.0.0.1:18765
     ```
   - 在节点参数中将「运行模式」切换为「连接外部 Sidecar」，填写 `127.0.0.1:18765`。

## 依赖安装

- **零依赖开箱测试**：仅需系统或 Conda 中的 Python 3.10+（推荐安装 `numpy`），未配置模型路径时自动启用内置实时音高/共振峰变声预览后端，便于先验证整条链路和低延迟回环。
- **ONNX 推理**：安装 `numpy` 与 `onnxruntime`（Windows GPU 可用 `onnxruntime-directml` 或 `onnxruntime-gpu`），在节点中选择 `.onnx` 模型。
- **PyTorch RVC 推理**：在专用 Python 环境中安装 `torch`、`numpy` 以及自定义 RVC 推理包（提供 `cuttlefish_rvc_backend.create_converter(...)` 接口），并在节点中指定该环境的 `python.exe` 路径与 `.pth`/`.index` 文件。

## 二进制帧协议

所有帧均采用 5 字节定长头 `[msg_type: u8][payload_len: u32 LE]` 后接载荷：

| `msg_type` | 名称 | 方向 | 载荷 |
| --- | --- | --- | --- |
| `0` | `Hello` | Sidecar → Engine | JSON `{"protocol": 1, "token": "<hex>"}`（仅托管模式） |
| `1` | `Config` | Engine → Sidecar | JSON（采样率、通道数、模型/索引路径及全部实时参数） |
| `2` | `AudioIn` | Engine → Sidecar | `[seq: u64 LE][frames: u32 LE][f32 LE 交错样本]` |
| `3` | `AudioOut` | Sidecar → Engine | `[seq: u64 LE][frames: u32 LE][f32 LE 交错样本]` |
| `4` | `Status` | Sidecar → Engine | JSON `{"state", "backend", "latency_frames", "infer_ms", "error"}` |
| `5` | `Shutdown` | 双向 | 空载荷 |
