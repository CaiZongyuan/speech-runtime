# Speech Runtime

[English](README.md) · [简体中文](README.zh-CN.md)

**基于 Rust 的轻量、高性能、跨平台、本地优先流式语音基础设施。**

项目的核心交付是**可嵌入的 Rust 语音运行时与 SDK**。应用可按需接入流式识别、语音合成和全双工交互。运行时将提供可替换的引擎、可确定性回放的交互策略和可复现的基准评估。

> **Core v0.1 设计已确认。** 运行时实现、硬件实测与平台验证待开展。[首个 M0 用例](docs/CORE.zh-CN.md#首个一致性用例)

## 首期场景

先让无界面的 Rust 调用方能够流式传入音频、接收有序事件并可靠取消。CLI 复用同一套公开 API。桌面端和 Web 端用于开发、测试和演示。核心通过 SDK 测试、确定性回放、CLI 轨迹和真实设备测量验收。首台基准机采用 Windows 11、CPU 推理和 WASAPI。[运行时与宿主边界](docs/PLAN.zh-CN.md#运行时与宿主)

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
