# Speech Runtime

[English](README.md) · [简体中文](README.zh-CN.md)

**基于 Rust 的轻量、高性能、跨平台、本地优先流式语音基础设施。**

**可嵌入的 Rust SDK** 提供独立的流式识别、听写、语音合成和全双工控制。应用可以传入带时间戳的 PCM，在自己的工作线程上驱动会话。设备适配器、模型引擎和网络回复服务均可按需启用。

> **开发版。** Windows 已跑通本地 TinyASR、NeuTTS、Mili-TTS 及 WAV 到 WAV 级联。Android ARM64 真机已运行 C 识别接口和 Java/JNI 生命周期测试。现场声学表现、真人听测和 B0 冻结仍待完成。[验证证据与限制](docs/VALIDATION.md)

## 运行 M0 检查

从仓库根目录使用 Rust 1.98.0，本地开发使用 [huacnlee/cargo](docs/PLAN.md#local-development)。以下命令使用合成输入，无需界面。首次构建需能下载锁定的 crate 或使用已填充的 Cargo 缓存。

```sh
cargo test --locked --workspace
cargo run --locked -p speech-cli -- conformance
cargo run --locked -p speech-cli -- replay --trace benchmarks/fixtures/cancellation-v1.jsonl
cargo run --locked -p speech-cli -- models verify
```

合成取消用例核对 16 条观测、480 帧送播、2 次过期拒绝、1 次重复回执和 1 次取消。[回放格式](benchmarks/README.md) · [模型清单](docs/MODELS.md)

桌面音频按需启用。运行 `cargo run --locked -p speech-cli --features native -- devices` 枚举设备。同一特性提供 `record` 和 `play`。Linux 需要 ALSA 开发头文件。[桌面音频](docs/AUDIO.md)

## 运行流式语音

[Mili-TTS](docs/MILI.md) 通过纯 Rust 在本地合成普通话，提供苏晴（`suqing`）、林溪（`linxi`）和陆川（`luchuan`）三种音色。桌面端在「实时对话」或「听写」中选择「合成引擎 → Mili-TTS」。以下命令下载公开的 Q8_0 模型并生成 WAV。

```sh
cargo build --release --locked -p speech-cli --features mili,fetch
target/release/speech models fetch --manifest models/mili-tts.toml
target/release/speech tts --tts-engine mili --voice suqing --text "你好，欢迎使用本地语音。" --output mili.wav
```

默认构建无需权重。先运行确定性双话轮用例，再按[识别引擎](docs/ASR.md)和[合成引擎](docs/TTS.md)说明配置可选能力。TinyASR 下载命令由用户主动执行，安装两套公开语言模型和辅助资产。NeuTTS 使用单独授权的本地文件。每次合成选用新输出路径。

```sh
cargo run --locked -p speech-cli -- duplex
cargo build --release --locked -p speech-cli --features engines,fetch
target/release/speech models fetch --manifest models/tinyasr.toml
target/release/speech asr --file input.wav --language zh-Hans
target/release/speech tts --text "你好，欢迎使用本地语音。" --lang zh --output sample.wav
target/release/speech cascade --file sample.wav --reply "已收到。" --output reply.wav
```

`cascade` 对单个文件执行离线回复流程。点击[桌面端实时对话](docs/DESKTOP.md#realtime)的「开始对话」或运行 [`talk --mic`](docs/LIVE.md) 启用持续采播。两者共用 Rust 全双工会话。桌面端默认在本机复述，也可以选择固定回复或手动配置流式模型。[听写 API](docs/DICTATION.md) 支持手改保护和分作用域词典。[评估工具](docs/EVALUATION.md)可对已记录的观测独立评分。

## 嵌入 SDK

在 Windows 桌面端打开「模型配置」，选择本机 Claude Code、Codex 或 Pi 的服务商和模型，点「用于实时对话」。模型列表从本机读取，凭据由原生宿主管理。[配置说明](docs/DESKTOP.md#model-settings)

打开「实时对话 → 监控」查看每轮请求上下文、HTTP 与推理信号、各阶段耗时、语音合成输入和失败详情。网络回复默认开启「语音优先」，可选「携带近期对话」仅发送已完整送播的轮次。[计时口径](docs/LIVE.md#timing-a-reply) · [LiveKit 实现对照](docs/LIVEKIT.md)

- [Rust 异步识别](docs/ASR.md#read-ordered-events-asynchronously) · [Android JNI](docs/ANDROID.md) · [iOS Swift](docs/IOS.md)
- [移动端 PCM 生命周期](docs/MOBILE.md) · [C 流式识别](docs/ASR-FFI.md) · [C 调度接口](crates/speech-ffi/README.md)
- [浏览器 Worker 与 Node.js](docs/WEB.md) · [Python](bindings/python/README.md) · [NSH 开发宿主](docs/DESKTOP.md)

## 首期场景

CLI 通过公开 Rust API 验证运行时。桌面端和 Web 端用于开发、测试和演示。核心通过 SDK 测试、确定性回放、CLI 轨迹和真实设备测量验收。首台基准机采用 Windows 11 和 WASAPI。[运行时与宿主边界](docs/PLAN.zh-CN.md#运行时与宿主)

- **智能流式语音输入**：实时临时文字、二次解码与修订、动态上下文热词、保守文本整理和用户可控提交。
- **流式 TTS**：低延迟 PCM、词级时间戳、可靠取消；建立中文模式英文读音的独立评估。
- **全双工语音**：持续收听、回声消除、话轮判断、打断及可替换流式 Responder。

## 架构

```mermaid
flowchart LR
    Mic[麦克风] --> Audio[音频 I/O + DSP / AEC]
    Audio --> ASR[流式 ASR]
    Audio --> Policy[交互策略]
    ASR --> Dictation[文本修订及优化]
    ASR --> Policy
    Policy <--> LLM[Responder 接口]
    LLM --> Seg[文本分段]
    Seg --> TTS[流式 TTS]
    TTS --> Render[播放队列]
    Render --> Speaker[扬声器]
    Render -. 实际播放参考 .-> Audio
    ASR -. 事件 .-> Lab[Benchmark / 回放 / HL]
    Policy -. 事件 .-> Lab
    Render -. 时序 .-> Lab
```

首期候选：TinyASR、NeuTTS Mini 1、CPAL、WebRTC APM、Euphon VAD-R、DuplexTurn。原生基线不强制依赖 Python；模型引擎独立可选、版本锁定。

## 开发计划

- [Core SDK 契约与首个一致性用例](docs/CORE.zh-CN.md)
- [完整开发计划（中文）](docs/PLAN.zh-CN.md)
- [Full engineering plan (English)](docs/PLAN.md)
- [并行开发与验收](docs/PLAN.zh-CN.md#5-实际实施顺序) · [本地 Cargo 与工作树设置](docs/PLAN.zh-CN.md#本地开发) · [术语表](GLOSSARY.md)
- [主 Roadmap #1](https://github.com/CaiZongyuan/speech-runtime/issues/1)

| Issue | 工作包 |
| --- | --- |
| [#7](https://github.com/CaiZongyuan/speech-runtime/issues/7) | Rust 核心、音频 I/O、模型 Manifest 与 CI |
| [#3](https://github.com/CaiZongyuan/speech-runtime/issues/3) | 流式 ASR 与智能语音输入基线 |
| [#6](https://github.com/CaiZongyuan/speech-runtime/issues/6) | 可取消流式 TTS 与中英混读 |
| [#4](https://github.com/CaiZongyuan/speech-runtime/issues/4) | 异步全双工级联及话轮模型对比 |
| [#5](https://github.com/CaiZongyuan/speech-runtime/issues/5) | Benchmark、Trace、确定性 Replay |
| [#8](https://github.com/CaiZongyuan/speech-runtime/issues/8) | Heuristic Learning 候选算法与独立评估 |
| [#2](https://github.com/CaiZongyuan/speech-runtime/issues/2) | 跨平台 SDK、手机/浏览器验证、授权审查 |

先运行核心音频、ASR、TTS，再运行全双工级联并冻结 B0；之后才做算法优化。跨平台边界从第一天设计，实际支持以真机验证为准。

## Heuristic Learning

受 [Beating Neural Nets with Code](https://trinkle23897.github.io/beating-neural-nets/) 启发：让 Coding Agent 离线提出、实现和测试可版本化的启发式算法，独立评价器通过固定 Benchmark、时序回放、留出集、质量约束、人工审查和回滚机制筛选改进。实时运行时不自行修改代码。

## 范围与授权

v0.1 聚焦接入现有引擎和实测各平台能力，模型训练和完整 Agent 产品在本期范围之外。原始音频与私人转录默认留在本地，科研录音需要授权。

Speech Runtime 自研代码和文档采用 [MIT 许可证](LICENSE)。第三方代码、权重、声音和数据集分别遵守各自的条款，分发前按实际组合审查。模型由用户主动下载。
