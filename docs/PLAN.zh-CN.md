# Speech Runtime — v0.1 详细开发计划

[English](PLAN.md) · [主 Roadmap #1](https://github.com/CaiZongyuan/speech-runtime/issues/1) · [术语表](../GLOSSARY.md) · [开发顺序](#5-实际实施顺序)

**2026-12-30 · 开发版。** SDK 和 CLI 已跑通本地识别、合成及离线级联。实时宿主和评估器已有实现，B0 冻结仍需现场声学和独立留出集证据。英文版为工程决策主版本。[验证记录](VALIDATION.md)

## 1. 项目定位、范围与设计原则

**核心交付是可嵌入的 Rust 语音运行时与 SDK。** 开发者可在已有应用中独立接入流式识别、可取消的合成和全双工会话。中英文技术听写是首个端到端用例。桌面端和 Web 端用于开发、测试和演示，核心各阶段均须能脱离这两个界面独立验收。[ADR 0003](adr/0003-runtime-and-reference-hosts.md)

1. 智能流式语音输入：说话 → 临时文字 → 二次识别修订 → 保守文本整理 → 用户确认/提交。面向中文及英文科研、编程和专业术语输入；应提供热词、上下文与原始识别结果。
2. 流式 TTS：接收完备文本或来自上游的增量分段，尽快生成 PCM 并播放；可以随时停止；记录生成词和实际播放进度，重点量化中文句子读英文的质量。
3. 全双工：持续听取麦克风，同时播放 Agent 语音；根据实际回声消除后的语音、ASR 与话轮特征决定接话、等待、暂停、继续或打断。LLM 可以是任意本地/远程 API，也可以用确定性 Mock Responder；不依赖特定 Agent Runtime。

原则：Rust 优先、CPU 优先、Local-first、Streaming-first、模型可替换、可嵌入、可取消、可观测、可复现。共享逻辑从一开始保留 WASM 编译能力，不在共享核心强制引入 Tokio、原生音频设备或 C++ 模型；已有 Rust/C/C++/ONNX 高性能推理内核优先复用，不需重写 ggml 或重新训练语音模型。Python 可以用于科研分析与独立评价，不能成为原生部署的硬依赖。

首期排除：新模型训练、完整 Agent 工作台、视觉持续感知、电脑控制、多 Agent 编排、全部 OS 的系统级输入法、商业化声音克隆服务和在线无审查自修改算法。

## 2. 架构

### 运行时与宿主

| 边界 | 责任 | 验证方式 |
| --- | --- | --- |
| 可移植核心（`speech-core`） | ID、时钟域、流式事件、修订规则、确定性策略和取消语义 | 虚拟时钟与固定用例测试、wasm32 编译 |
| 可嵌入 SDK（`speech-runtime`） | 公开的 ASR、TTS、双工会话与调度，可选听写能力和共用词典 | 无界面的 Rust 调用方直接通过公开 API 驱动各类会话 |
| 适配器 | 模型引擎、原生音频、浏览器音频、设备时钟与送播回执 | 模拟适配器验证契约，再用锁定版本的引擎和真机测试 |
| 宿主 | CLI、桌面和 Web 演示端、下游应用提供输入、消费事件，负责展示、持久化及平台操作 | CLI 轨迹和回放验证运行时，各宿主单独做集成验证 |

宿主依赖 SDK。可移植核心独立于 CPAL、原生 FFI、浏览器 API、NSH 和 JavaScript 工具链。全新检出后，仅用 Rust 开发环境即可构建并测试基础 SDK 与 CLI，无需 Node、NSH、WebView2 或常驻服务。无权重测试使用固定用例，平台能力仍需相应真机和浏览器验证。

```mermaid
flowchart LR
    Mic[麦克风] --> Audio[音频设备 / DSP / AEC]
    Audio --> ASR[TinyASR / 可替换 ASR]
    Audio --> Turn[快速 VAD + 话轮模型]
    ASR --> Doc[听写修订 / 文本整理]
    Doc --> Host[宿主审阅和提交]
    ASR --> Policy[Interaction Policy + Controller]
    Turn --> Policy
    Policy <--> R[Responder / Mock / LLM]
    R --> Seg[语义分段 / 文本前端]
    Seg --> TTS[NeuTTS / 可替换 TTS]
    TTS --> Render[播放队列]
    Render --> Spk[扬声器]
    Render -. 实际播放信号 .-> Audio
    Render -. 双通道参考 .-> Turn
    ASR -. 事件 .-> Lab[Benchmark / Replay / HL]
    Policy -. 事件 .-> Lab
    Render -. 时序 .-> Lab
```

### 2.1 仓库结构（预定）

```text
speech-runtime/
  Cargo.toml
  crates/
    speech-core/     # ID、事件、音频帧、时钟、接口、文本及纯策略
    speech-audio/    # 可选桌面 CPAL、环形缓冲和 WAV 转换
    speech-models/   # 注册表、会话与调用生命周期、可选模型清单
    speech-ffi/      # 移动端宿主 PCM 的实验性 C 接口
    speech-asr/      # 流式 TinyASR 和外部解码器
    speech-dictation/ # 手改保护、审阅、词典和整理
    speech-bench/    # 独立评分与基线检查
    speech-wasm/     # 浏览器及 Node 入口
    speech-tts/      # 文本前端、分段、流式合成、播放状态
    speech-runtime/  # SDK 门面、双工控制、流式回复与调度
  engines/           # 规划中的对照适配器
    sherpa/          # 替代 / 比较引擎
    euphon/          # 神经话轮模型对比
    duplexturn/      # 神经话轮模型对比
  bindings/          # C ABI、WASM、Node.js、Python、Swift、Kotlin/JNI
  apps/              # 无界面 CLI、可选桌面和 Web 演示端
  models/manifest.toml
  benchmarks/        # 数据集锁、独立评价、固定 fixture
  lab/               # replay、实验、候选和报告
  docs/
```

实际入口见[工作区](../Cargo.toml)和[运行说明](../README.zh-CN.md#运行-m0-检查)。TinyASR、NeuTTS 和 Mili-TTS 适配器位于对应语音 crate 内。engines 目录表示规划中的候选适配器。

### 2.2 责任与状态

| 层 | 责任及状态 | 故障处理与接口 |
| --- | --- | --- |
| Audio Backend | 采集/播放、设备、硬件时钟、样本偏移与不连续 | 有界缓冲、过载/丢帧可记录、设备断开恢复；回调不等待其他线程 |
| ASR Engine | 不可变模型共享；每个 Session 独立管理语言、状态及事件 | push、finish、cancel；原始识别与文本整理分开；错误回退原文 |
| TTS Engine | 模型/音色、生成代次与文本片段；PCM/词时间戳 | 单模型串行调用、回调取消、拒绝过期块、清理当前代次播放队列 |
| Interaction Policy | 因果特征与当前对话状态 → 类型化动作 | 固定阈值基线、状态机、诊断原因和版本；无未来信息 |
| Responder | 每次请求对应 Turn/Generation ID，文本 delta 流 | Mock 可完全离线重放；网络超时、取消、迟到响应丢弃；副作用须待意图确认 |
| Evaluator | Ground truth、数据分割、固定指标与每条样本结果 | 独立评价、版本化、不允许候选修改测试集与指标 |

音频回调只做预分配缓冲和轻量读写；不要进行模型推理、分配大型对象、阻塞锁和网络操作。原生 CPAL 以设备采样率/格式输入，处理后给 ASR 16 kHz mono float PCM；TTS 生成 24 kHz mono，再转实际设备采样率。APM 以 10 ms 块处理采集与播放；ASR 及话轮模型有各自的帧/块长度。时间戳统一采用单调时钟和样本序号，并记录时钟域、漂移、不连续。AEC 参考为实际送入播放设备的信号（音量、暂停、取消后的 PCM），不是尚未播放的合成音频；硬件消费与真实可听时间的差异必须标注估计误差。

全双工保持相互独立的状态：Capture（停止/活跃/故障）、Turn（收听/候选结束/确认）、Response Job（空闲/生成/取消）、Output（静音/播放/暂停）。旧代次的 Token、PCM 不能进入当前代次。检测到疑似打断时先快速暂停播放。确认打断后取消当前代次并清空队列，误判时从首个尚未送播的样本恢复。已交付语音历史依据播放游标更新。

### 2.3 建议 API 与事件

[Core SDK 契约](CORE.zh-CN.md) 定义两种音频路径和共用测试。宿主可传入带时间戳的 PCM，消费音频块并报告实际送播进度。托管设备复用同一接口。可移植核心根据显式状态和观测同步决策，运行时负责调度工作线程并可提供异步事件流。Live、Offline、Replay 使用不同的时钟与输入驱动同一套策略。[ADR 0004](adr/0004-drive-the-core-with-timestamped-pcm.md)

引擎实现、已加载模型与会话各自管理生命周期。有界模型注册表负责按需加载、复用兼容的模型及显式卸载，遵循各引擎的共享与并发限制。应用可以组合单项能力，通过静态依赖、Cargo feature 和注入机制接入第三方 Rust trait 实现。

普通合成默认使用有界 `Queue`，实时回复默认使用同会话内的 `Replace`。要求立即执行时可选 `Reject`。容量不足时返回可重试的 `Busy`。模型卸载默认使用 `try_unload()`，仍有依赖时返回 `InUse`。显式调用 `unload_when_idle()` 后停止接收新会话，等待已有会话结束。[请求生命周期](CORE.zh-CN.md#请求生命周期)

规划 `SessionId`、`TurnId`、`UtteranceId`、`GenerationId`、`SegmentId` 等显式 ID。`AudioFrame` 包含时钟域、采样率、声道数、样本格式、首帧位置、帧数、单调时间及不连续标记。事件包括 Partial、Commit、ReplaceDraft、EndOfUtterance、TurnAction、TextDelta、PcmChunk、GeneratedWord、RenderedThrough、Cancelled、DeviceDiscontinuity、Fault。每个事件携带类型化载荷、源时间、可观测时间、会话内序号及格式版本。M0 建立共用契约。

ASR 的 `Commit` 追加稳定文字。听写层接收针对指定版本的手动修改和提交回执。修订可直接更新未触及的范围，与手改或已提交内容冲突的部分作为建议返回给宿主。[ADR 0001](adr/0001-separate-recognition-from-submission.md)

ASR、TTS 与 Duplex 会话均可独立使用。CLI 和 NSH 桌面宿主各自在进程内嵌入 Rust SDK。需要跨进程调用时可增加 HTTP 适配层。C ABI 通过 opaque handles 管理所有权、错误、版本和取消，WASM 绑定纯核心和兼容引擎。

### 2.4 架构源码锚点

本次阅读了下列项目的真实源码或官方实现示例，链接尽量锚定观察到的提交；模型权重还需单独锁住 revision/SHA-256。

| 来源 | 源码和关键发现 |
| --- | --- |
| TinyASR | [session.rs](https://github.com/dkaraush/tinyasr/blob/8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0/src/session.rs)、[lib.rs](https://github.com/dkaraush/tinyasr/blob/8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0/src/lib.rs)、[context.rs](https://github.com/dkaraush/tinyasr/blob/8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0/src/context.rs)：16kHz、40ms 帧、320ms 流式解码、full-context 修订；一个 Session 固定语言；Commit、Partial、Replace、EOU；多 Token 热词在二次 beam 解码中起效。 |
| NeuTTS Mini 1 | [C ABI](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/runtime/include/neutts.h)：24kHz 单声道，stream/word callbacks，音频回调返回 0 停止，单模型串行、每次完整段落至多约 30 秒。 |
| NeuTTS 中文前端 | [zh_g2p.cpp](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/runtime/src/runtime/text/src/frontend/zh_g2p.cpp)、[normalise.cpp](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/runtime/src/runtime/text/src/chinese/normalise.cpp)：非汉字逐 codepoint 切分（CRLF 特例）、Raw 输出间插空格、部分大写缩写展开。可能导致普通英文词逐字母读；修复需证明声学端也支持混读。 |
| CPAL | [平台与后端](https://github.com/RustAudio/cpal/blob/371bcadeaae13d0f8f05a78da10f324c745fa83c/README.md)：Windows WASAPI、Linux ALSA 等、macOS/iOS CoreAudio、Android AAudio、WASM Web Audio/AudioWorklet。 |
| WebRTC APM | [Rust Processor](https://github.com/tonarino/webrtc-audio-processing/blob/07b220c62ab57f3a2bd16f03dc6efae599d251aa/src/lib.rs)：process_capture_frame/process_render_frame 10ms 块，处理真实渲染参考与延迟。 |
| DuplexTurn | [README](https://github.com/rittim/DuplexTurn/blob/9ff713ae163a5e67c7e91ebb20fd3e1c6875c8e4/README.md)、[browser demo](https://github.com/rittim/DuplexTurn/blob/9ff713ae163a5e67c7e91ebb20fd3e1c6875c8e4/demo/browser.html)：40ms 双声道接口示例以及 Nano EOU ONNX WASM Demo；分别验证 EOT 和双声道打断/附和图。 |
| Euphon VAD-R | [模型卡](https://huggingface.co/tetiai/euphon-vad-r)：双通道 20ms 声学交互候选；官方指标非项目实测。 |
| sherpa-onnx | [Rust 示例](https://github.com/k2-fsa/sherpa-onnx/blob/5050bf596f16ee971c104a585daa14a56cf32646/rust-api-examples/README.md)、[浏览器 ASR](https://k2-fsa.github.io/sherpa/onnx/wasm/hf-spaces.html)、[WASM TTS](https://k2-fsa.github.io/sherpa/onnx/tts/wasm/index.html)：可替换中英 ASR/TTS 和浏览器备选，不是必选依赖。 |

### 2.5 首版引擎选择

| 能力 | 首版实现 | 备选或对照 |
| --- | --- | --- |
| 语音识别 | TinyASR 及其必需的 Silero VAD 模型 | sherpa-onnx 双语 ASR |
| 语音合成 | NeuTTS Mini 1 上游原版 T0，普通话可选 [Mili-TTS](MILI.md) | sherpa-onnx TTS |
| 设备采播与回声消除 | CPAL 和 WebRTC APM | 平台音频与经验证的系统 AEC |
| 快速打断检测 | 在回声消除后的信号上运行轻量本地 VAD | 单独评估 Silero VAD 在此通道的表现 |
| 话轮判断 | B0 固定规则，结合 EOU 和静音回退 | Euphon VAD-R 和 DuplexTurn |
| 文本整理 | 本地规则和词典 | 用户主动请求 Compose，选用本地或明确启用的远程 LLM |

TinyASR 加载识别模型时一并加载 VAD，模型清单需要锁定两项资产。双工快速暂停通道独立运行，ASR 仍在处理当前分块时即可响应。[TinyASR 加载逻辑](https://github.com/dkaraush/tinyasr/blob/8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0/src/lib.rs#L138-L174)

## 3. 开发任务、里程碑和验收

主 Issue [#1](https://github.com/CaiZongyuan/speech-runtime/issues/1) 维护全局追踪。M0 开始 Trace、固定用例和跨平台验证。M1 通过公开 Rust API 和 CLI 分别验收 ASR、听写和 TTS。M2 集成全双工，M3 冻结基准，M4 才进入 HL。M5 按各平台实测结果发布。一个 Issue 同时包含 SDK 和演示任务时，分别记录验收证据。核心验收通过即可推进下一阶段，待验证的演示任务继续保持开放。

### M0 — Rust Core、Audio、CI

追踪 [#7](https://github.com/CaiZongyuan/speech-runtime/issues/7)。先做最少的共享基础设施，不做完整 UI。

- [x] 工作区已有可移植核心、Runtime、CLI、模型注册表、可选桌面音频和移动端 C 验证接口。通过[公开调用方测试](../crates/speech-core/tests/host_pcm.rs)验证 PCM 布局、中断和时钟连续性。
- [x] 类型化 ID、有界调度、分阶段取消、送播回执，以及原始转写修订、独立草稿和已提交快照。[生命周期测试](../crates/speech-runtime/tests/lifecycle.rs) · [转写测试](../crates/speech-core/tests/transcript.rs)
- [x] 模型按需加载、资源预留、卸载策略，以合成资产离线验证大小及 SHA-256。[模型测试](MODELS.md)
- [x] CLI 一致性测试、JSONL 回放和模型命令。Windows 已验证 CPAL 0.18.2 设备枚举。[桌面音频](AUDIO.md)
- [x] Android、iOS 真机和 iOS 模拟器的 ARM64 静态库构建、Android NDK 交叉链接及 WASM 运行时构建。[移动端范围](MOBILE.md)
- [x] `4a52855` 已通过托管运行器的 Windows、macOS、Linux、wasm32、Android 和 iOS 构建检查。[CI 矩阵](../.github/workflows/ci.yml) · [运行记录](https://github.com/CaiZongyuan/speech-runtime/pull/12/checks)
- [ ] 验证移动应用链接、真实中断恢复和路由切换。
- [x] 合成测试覆盖采集转 16 kHz、24 kHz 输入重采样、有界 SPSC 队列、采集溢出、播放欠载、时钟重置及设备错误。[音频测试](../crates/speech-audio/src/callback.rs)
- [ ] 真机验证设备选择、热插拔和不连续恢复。验证 ASR、TTS 和 DSP 并发时的回调预算，音频回调中禁止推理、内存分配、锁和网络 I/O。
- [x] 通过 Sonora 0.3.0 提供可选 WebRTC AEC3，成对处理 10 ms 采集与实际送播信号，支持时钟映射、断流处理和合成回声环回。[音频实现](AUDIO.md)
- [x] TinyASR 公开资产锁定及显式下载。Mini 1 Q8 预置音色配置支持独立授权后的校验。[识别](ASR.md) · [合成](TTS.md)
- [ ] 在授权的真实设备上运行 `speech record` 和 `speech play`，记录回调统计及故障后的显式重开流程。
- [x] 运行 `cargo fmt --check`、Clippy 和测试。CI 编译 Windows、macOS、Linux 与 wasm32 目标上的可移植核心。由外部 Rust 调用方通过公开 API 驱动模拟音频和引擎，CLI 运行同一用例。在未安装界面工具链或受限权重的环境中核对事件顺序与取消行为。

验收：真实桌面麦克风→WAV、WAV→扬声器；模拟设备验证溢出、时钟、错误和清理；可复用的跨平台核心与模型锁，不依赖私有资产即可进行硬件无关测试。

### M1-A — Streaming ASR 与智能语音输入

追踪 [#3](https://github.com/CaiZongyuan/speech-runtime/issues/3)。

**核心要求：复用 TinyASR 的真实能力，不重复实现其二次解码。** 上游 Session::push 接收 16kHz PCM，内部 40ms 帧，320ms 流式 greedy 与有左上下文的 full-context 重解码。单语言 Session 不能宣称任意中英混合识别。

- [x] 锁定 TinyASR ABI 10 与模型资产，提供模型所有权、beam、线程和语言控制。已验证运行时加载与可选静态链接的 C 接口。[适配器](ASR.md) · [C 调用方](ASR-FFI.md)
- [x] 通过有界队列[异步读取识别事件](ASR.md#read-ordered-events-asynchronously)，覆盖背压重试、终止事件送达和解码错误传递。[测试](../crates/speech-asr/tests/events.rs)
- [x] SDK 和 JSONL 命令行入口（`speech asr --file <wav>` 或 `speech asr --mic --language zh-Hans`）提供有序的临时、稳定、替换和语句结束事件，保留词间连接标记、时间戳与原始结果。默认识别语言为 `zh-Hans`，可选 `zh-Hant` 和 `en`。切换语言时新开会话，自动语言路由另行实验。[语言选择](https://github.com/dkaraush/tinyasr/blob/8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0/src/lib.rs#L89-L111) · [模型语言代码](https://github.com/dkaraush/tinyasr/blob/8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0/web/index.html#L278-L294)
- [x] 事件合并：`Commit` 是新增稳定词，`Partial(open, tail)` 是替换临时范围，`Replace` 是 tinypar 结束时可能全量替换前文。应用内暂存可修订；已插入其他应用中的文本不能静默被全量替换。实现 monotonic revision、去重、乱序丢弃、暂停、结束和取消。
- [x] 将显式热词、作用域内的词典提示和授权上下文按优先级限量合并，保留来源、有效期及分数，一次更新同一张图。用常见词、技术术语及缺席干扰词验证提示开关和 beam 1、4 四种组合。[SDK 筛选规则](ASR.md#select-hotwords-and-approved-context) · [合成样本结果](ASR-BENCH.md#technical-sample-results-2026-12-29)
- [x] 默认 **Clean**，本地规则和词典负责保守去口头语、标点、格式及术语修正。**Verbatim** 保留口述原貌。**Compose** 由用户主动请求，由宿主注入改写服务，预览差异后再接受。拒绝或失败时保留原草稿。
- [x] 提供可选的听写层，处理草稿编辑、冲突建议、接受、撤销和重做。通过公开的会话接口验证暂停、恢复、结束和取消。原始识别接口可独立使用。
- [x] 宿主传入共用词典，条目包含标准写法、别名、ASR 热词、TTS 读音提示、分类及全局或项目作用域。识别、Clean 和语音合成分别读取需要的字段。例如“PyTorch”可以有“pytorch”别名和“pie torch”读音提示。测试项目词条隔离及读音提示对标准写法的保护。
- [ ] 中英混合识别验证。对比 TinyASR 的 zh/en Session 与 sherpa-onnx 双语 Zipformer/Paraformer，分别报告单语言和句内语言切换的结果。LID 只能辅助选择会话语言。[sherpa-onnx Rust 示例](https://github.com/k2-fsa/sherpa-onnx/blob/5050bf596f16ee971c104a585daa14a56cf32646/rust-api-examples/README.md)

验收时通过无界面的调用方测试含英文术语的中文技术听写。中途把“React”手动改成“React 19”，随后模拟同时改写该处和后续未编辑分句的整段替换。保留手改、更新后续分句、对冲突返回建议，验证撤销和重做。提交后再到达的整段替换不得改变已提交版本。测量 CER/WER、术语精确率和召回率、误插入、首字与最终结果延迟、修订次数、整理延迟、内存和 RTF，保留原始输出作对照。

离线验证 Clean。固定词典含 `rust → Rust` 时，输入“嗯，不要把 rust 的 timeout 改成 50 ms”，结果必须保留“不要”“Rust”“timeout”和“50 ms”。另测人名、单位、代码标识符及否定词。整理失败回退原文，修改已提交内容须由用户确认。

### M1-B — 流式 TTS 与中英混读

追踪 [#6](https://github.com/CaiZongyuan/speech-runtime/issues/6)。

- [x] 可选 Mini 1 C ABI 适配器，RAII 管理句柄，同一工作线程串行调用，关闭遥测并限定回调生命周期。已测试的库报告 ABI 2.0.1，源码构建溯源待验证。[合成说明](TTS.md)
- [x] 验证文件输出、回调取消、首次加载及 14 条提示在模型预热后的首个 PCM 耗时。[CPU 计时](TTS.md#local-cpu-timing-2026-12-29)
- [x] 接入 Mili-TTS Q8_0 三种音色和 Yomi 多音字模型，支持宿主提供模型字节、原文时间对齐和有界 PCM 分块。CLI、Python 和桌面端均可选音色。[Windows 验证](VALIDATION.md#mili-tts)
- [ ] 用 `speech tts --text ... --lang zh --voice ... --stream` 实测播放、队列背压、首次可听声音和拦截后的硬件尾音。
- [x] 取消时立即使代次失效，拒绝迟到音频块并请求引擎协作停止。最终输出队列的管理方确认送播拦截后发出一次 `Cancelled`。通过 `wait_released()` 单独等待引擎资源释放。按送播回执更新交付历史，并报告硬件延迟估计。[ADR 0005](adr/0005-cancellation-and-engine-release.md)
- [x] 上游每次调用接收完整文本且最长约 30s，所以自研 text segmenter：识别句界/短语、缩写、小数、代码、长度与等待时间；LLM Token stream 先入缓冲再产生文本片段。输出流式不等于无界输入流式。
- [x] 取消时拒绝迟到的音频和回复文本，用已接受的送播回执核对每个词的完成情况。被截断的词标为未确认。[合成回执测试](../crates/speech-runtime/tests/words.rs)
- [x] 建立中英混读语料：普通英文词、缩写 API/GPU、PyTorch/AlphaFold 等大小写混合、版本号、5 mg/mL 数值单位、代码名与人名；不同类型分别指定应按单词读还是拼读。
- [ ] T0 原始 NeuTTS；T1 保留拉丁字母 run；T2 发音词典与缩写判别；T3 混合 G2P（仅模型符号兼容时）；T4 分段多语言合成及跨段音色、韵律检查。保持最小改动和源码可追溯；如确实验证则考虑提交上游。若修复前端不能自然中英混读，记录负结果而非宣称修复。
- [ ] 可选多语言 sherpa-onnx TTS 对比；NeuTTS 浏览器原生部署单独做 Spike，不阻塞原生 baseline。

验收时验证 24 kHz PCM 到达即可连续播放，超长文本明确分段或提示。在队列压力下验证代次立即失效、送播拦截仅确认一次、拦截后旧代次新增送播样本为零。单独测量设备缓冲尾音。测冷/热启动、引擎 TTFA、首次可听延迟、RTF、实际停止延迟、CPU/RSS 和并发 ASR 影响。混读测试输出原文、期待读法、规范化/G2P、模型/音色/seed、音频及人工听测。独立 ASR 辅助评估内容准确度。建议指定设备 warm TTFA ≤100 ms。

### M2 — 异步全双工级联 Baseline

追踪 [#4](https://github.com/CaiZongyuan/speech-runtime/issues/4)。依赖可运行的 ASR、TTS 与音频核心。

- [ ] ASR 持续捕获，不因 Agent 说话而停止采集。实际播放 reference 做 AEC，检测扬声器 echo-only、headset、speaker、double-talk、噪声、设备切换。必要时使用宿主 AEC 并记录能力，不重复处理。
- [x] 快速打断通道独立于 320 ms ASR 分块。AEC 后的 VAD 或能量检测触发临时暂停，随后结合语音持续时间和文本区分真实打断、短附和与咳嗽。限制暂停时长，误判时从送播游标恢复。
- [ ] B0 最小实现：TinyASR EOU + 静音 fallback；固定 VAD 与状态机。动作 WAIT、PREFILL（B0 默认不启用）、COMMIT/RESPOND、PAUSE、RESUME、CANCEL/BARGE_IN、BACKCHANNEL，记录决策原因/版本/阈值。ASR 句子冻结不等于用户话轮已结束。
- [ ] Capture/Turn/Response/Output 独立状态；turn & generation ID；取消 responder、TTS、播放队列，丢弃迟到 token/PCM，Fast path 和 Confirmation path 独立。对话历史尽可能基于实际已经播放的内容。
- [x] 用离线 Mock 和可选 HTTP 流式接口测试 `Responder` 的增量文本、完成、错误、取消和过期事件。话轮策略与外部服务执行解耦。[控制器测试](LIVE.md#verify-without-devices-or-models) · [本地回环测试](VALIDATION.md#recognition-and-synthesis)
- [x] SDK 提供转写修订、话轮状态、生成与送播的词、暂停、恢复和取消事件。用 CLI 验证离线级联和合成打断场景。[逐词送播](LIVE.md#match-generated-words-to-playback) · [证据](VALIDATION.md)
- [ ] Comparator：Euphon VAD-R 的双通道 20ms，DuplexTurn Nano 的 40ms 接口；验证实际 ONNX 文件、缓存、heads、输入采样率、语言、输出、状态更新和 license。浏览器 EOU demo 不代表双通道 barge/backchannel 全部验证。模型需持续上下文时不得随意停止；测试神经模型与 B0 的公平比较。

验收时应能边说边听，受控 echo-only 场景中不会自行触发回复，简单附和或正常思考时不会误打断。确认打断后，旧代次的语音不能再次播放。覆盖用户接着说、暂停、重叠、取消竞态、设备错误、Responder 异常与断线。使用确定性 Mock 回放和真人测试，测量 false cutoff、endpoint wait、barge-in P/R、false interruptions、起声到暂停与停止、EOT 到首个可听回复、CPU/RSS 和 p50/p95。60 分钟内队列有界且无持续增长。

**快速暂停目标为 ≤150 ms**，从标注的用户真实起声时刻计到因暂停而首次输出静音的送播块。另记取消决策和最终停止时刻。误把附和当成打断时，记录误暂停次数及恢复耗时。随送播测量一起报告设备缓冲和时间估计误差。

### M0–M3 — Benchmark、Trace、Replay 和 B0 冻结

追踪 [#5](https://github.com/CaiZongyuan/speech-runtime/issues/5)。评价器与优化 Agent 分离。M0 即建立 Trace 格式、固定 fixture 和无权重测试，M3 才冻结完整实测报告。

**公开数据：**
- ASR：FLEURS zh/en、AISHELL-1、LibriSpeech，固定数据 revision、split、文本归一化；独立测试、避免训练数据泄漏。
- TTS：中英混读/数字/单位/缩写自建语料、固定参考读法、voice/seed、独立 ASR 与人工听测。
- Turn：[eot-bench](https://github.com/livekit/eot-bench/blob/40ecb13606bab9f284b71ae7ab04b6fa2345ceca/README.md)（hold/eot pause 标签，误抢话和延迟的权衡）、[TurnBench v2](https://turnbench.sesame.com/)（更严格的双通道评价）。另建真实中文、中英混合、多人/背景语音、附和、咳嗽、犹豫、重叠、扬声器回声数据；按 speaker/session/source 拆分 train/dev/held-out。

**运行和重放：**
- [ ] Dataset Manifest：来源、revision、checksum、split、许可和使用条件；只提交合法/授权的小型 fixture。真人语音/转录默认本地不留存，需明确授权才用于研究。
- [ ] 版本化 JSONL：单调时间、采样偏移、ID、采录与播放 PCM 引用（可选）、语言及 rate、临时/确认/替换版本、VAD/EOU/turn 概率、动作和原因、LLM 文本、TTS 词及真实 render cursor、取消、队列、错误和不连续事件。
- [ ] 记录请求调度策略、会话和代次 ID、接收结果、队列深度、代次失效、送播拦截确认、引擎释放和模型卸载结果。回放覆盖送播拦截确认与引擎释放的两种先后顺序。快速暂停的 ≤150 ms 目标仍计到首个静音送播块。
- [ ] Run Manifest：commit、Cargo.lock、引擎/模型/数据及 split revision/checksum、CPU/OS、SIMD/backend、线程、配置、seed、冷/热、离线或实时时序。每次保存 metrics.json、case JSONL、trace、summary 和可选授权音频。
- [ ] 虚拟单调时钟、录制的事件与双声道 PCM 重放分开；严格按当时可见信息进行决策，禁止未来数据泄漏；模拟 jitter、backpressure、echo、打断和失败。保存期望动作作为 golden trace 测试。
- [x] [命令与样例](EVALUATION.md)：`speech bench asr|tts|duplex --manifest ...`、`speech replay --trace ... --policy ...`、`speech compare --baseline ... --candidate ...`；退出码/输出可机读。CI 跑小 fixture，完整模型在声明硬件和可用权重的 runner 上实测。
- [ ] 冻结开发集、留出集、指标和 B0。评估器不可由候选修改；报告每样本、每语言、类别、数量、分位数、错误样本和硬件。真实人类会对新策略做出反馈，离线 replay 无法完整模拟，因此补充授权真人 A/B。

验收：清洁环境可使用固定 manifests/fixtures 复现同一 B0，并公平比较不同代码提交；回归检测旧 PCM、非法文本替换、未来信息泄漏、指标变更与测试集污染。

### M4 — Heuristic Learning 实验框架

追踪 [#8](https://github.com/CaiZongyuan/speech-runtime/issues/8)。参考 [Beating Neural Nets with Code](https://trinkle23897.github.io/beating-neural-nets/)。不做脱离证据的“规则超越一切模型”，用可量化的工程改进证明混合策略的价值。

| 实验 | 候选及问题 |
| --- | --- |
| H-ASR | 根据不确定性调整二次解码频率/beam、上下文热词、词典修订、文本稳定；同等识别质量下降低开销或提高专业词召回，约束误插入及语义变化。 |
| H-TTS | T0/T1/T2/T3/T4 混读和分段候选；用听测及独立识别评价发音、自然度和音色，测延迟与资源。 |
| H-TURN | B0 固定 VAD/EOU；H1 声学+文本程序决策；N1 Euphon/DuplexTurn；H2 neural+heuristic；A1 自适应调度、保持模型时序状态。固定误抢话率预算比较等待时间，打断单独评价。 |
| H-SCHED | CPU 线程预算、二次解码、分段长度、queue watermark、可取消的推测文本生成（不能触发副作用）。降低资源而不饿死音频线程。 |
| H-DSP | 后续比较 AEC 等已有算法参数、信号特征；不要过早替代成熟 DSP。 |

受控闭环：

```text
冻结 B0 + 开发集 + 独立评价
     → Trace / Replay / 失败样本
     → Coding Agent 分析并产生候选 patch
     → 在隔离 worktree / dev split 试验
     → 比较质量、延迟、资源 Pareto 及硬性约束
     → 独立留出集、回归与真人验证
     → Review → 版本提升 / feature flag / rollback
```

- [ ] 候选策略是版本化的 Rust 函数、配置或适配器，固定输入/状态/action 契约；在线运行时不会自行改代码。
- [ ] Agent 可访问 dev 数据与失败案例、在隔离 worktree 修改候选、按实验预算运行固定命令；不能修改评价器、基线、held-out、权限、目标限制和 golden fixtures，也不能自动部署。
- [ ] 保存 patch、commit、agent/model/version、prompt、实验配置/seed、成本与 per-case 输出。以多目标 Pareto 和硬性约束（无过期播放、无不可解释内容丢失、无未授权上传、无语义破坏）进行评价，避免单一可钻漏洞的 reward。
- [ ] 独立 reviewer 重跑留出集和回归；按说话人、Session、语言观察；报告样本量/不确定性，允许负结果，不以不合理提升率逼迫 Benchmark hacking。
- [ ] 通过人工审查的 PR 才提升策略版本；feature flag/可选发布；可切回冻结 B0。每个 ASR、TTS、Turn 至少完成一组可复现实验，发布成功和失败报告。

验收：baseline 与接受/拒绝的候选可以用同一命令与数据复现；无法改变独立 evaluator 及测试；至少得到可测实际收益或有价值的负结果；人工 A/B 验证自然度、附和、打断；版本可回滚，不是在线自进化。

### M5 — 跨平台 SDK、移动设备、浏览器与授权

移动 SDK 通过 [Android JNI](ANDROID.md) 和 [Swift](IOS.md) 提供带时间戳的 PCM 与流式识别接口。OnePlus PHK110 真机已验证原生识别和 Java PCM，Android 16 模拟器已验证 Java 识别，iOS 18.5 模拟器已运行 Swift 无模型测试。iPhone 真机与实际音频路由验证仍待完成。[平台证据](VALIDATION.md#android)

追踪 [#2](https://github.com/CaiZongyuan/speech-runtime/issues/2)。不阻塞 M1/M2 的真实原生运行。

| 平台 | 首期路径 | 尚需验证 |
| --- | --- | --- |
| Windows/macOS/Linux | Native Rust + CPAL + APM + optional engines | 各设备、系统输入、Wayland、不同 CPU |
| Android/iOS | Native C ABI、JNI/Kotlin、Swift、系统音频 | 权限、路由/中断、功耗、内存、APP 生命周期；系统 IME 特有限制 |
| Browser | wasm-bindgen + AudioWorklet + worker + TinyASR WASM；ONNX Runtime Web 对比 | NeuTTS C++/ggml/中文前端数据/ICU/mmap/WASM SIMD、量化模型与音色加载；各浏览器实际能力 |

- [ ] Capability matrix：区分 validated、experimental、unsupported（含 engine 版本、OS、真实设备、后端、单/多线程、AEC 及全局输入）。不要承诺所有平台功能一致。
- [ ] **P0 Rust SDK** 是首要集成路径。**P1 C ABI** 在 M0 设计、M1 用最小 C 调用方验证，M5 稳定版本握手、不透明句柄、所有权、错误和取消契约。SDK 的 ABI 独立于上游引擎的 C 接口。
- [ ] **P1 WASM 和 TypeScript/Node.js** 绑定遵循 Rust 契约。**P2 Python、Swift 和 Kotlin/JNI** 按需接入。移动端真机验证中断、路由变化、麦克风权限、内存压力、温控和生命周期。后台采集须符合平台授权要求。
- [ ] Web：AudioWorklet 采集和播放，Worker 运行推理；HTTPS/用户手势后获授权；SharedArrayBuffer 需要 COOP/COEP 等跨源隔离，实在不可用则使用 transferable messages、单线程/低资源路径。浏览器 AEC 与本地 APM 不重复使用。测试 Chromium/Safari/Firefox；不默认后台录音。
- [ ] NeuTTS WASM 可行性 Spike：C++/ggml 编译、前端 ICU/data、filesystem/mmap、SIMD/线程、gated models、PCM 流/取消。若未成功，显式标注本地 bridge/可选远程或 sherpa-onnx WASM TTS；网络选项需用户 opt-in。Browser ASR 可先独立发布。
- [ ] 桌面先应用内输入，再全局热键/剪贴板/IME；只有剪贴板未同时变化才恢复，用户确认目标，不向受保护字段注入。Android 使用 composing/commit；iOS 第三方键盘直接麦克风访问有限，优先主 App，不能承诺任意系统级语音输入。浏览器普通网页只应用于授权的页面字段。
- [ ] 分平台构建/发布 SDK 与 demo：Rust、C、WASM、移动端；默认不强制编译全部可选引擎。CI 与真实设备 smoke test 分离。
- [ ] 分发审查。每个构建附上[项目 MIT 许可证](../LICENSE)及对应第三方声明。按实际版本核查 NSH、TinyASR（GPL-3.0-or-later 和 App Store 附加许可）、NeuTTS Open License 1.1、ONNX 等依赖。权重、音色、数据集分别核查，受限资产由用户主动下载。

参考：[MDN AudioWorklet](https://developer.mozilla.org/en-US/docs/Web/API/AudioWorklet)、[Android InputConnection](https://developer.android.com/reference/android/view/inputmethod/InputConnection)、[Apple Custom Keyboard](https://developer.apple.com/library/archive/documentation/General/Conceptual/ExtensibilityPG/CustomKeyboard.html)、[NeuTTS License 1.1](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/LICENSE)。

逐平台记录实测状态，分别验证原生桌面完整级联、浏览器本地 ASR、原生手机 audio/ASR、C ABI 所有权和取消、WASM 构建及浏览器基准。声明广泛跨平台支持前须完成桌面、浏览器和手机验证。发布前明确各组合的能力、局限和许可证。

## 4. 建议验收指标与定义

以下为可调整的 prototype 工程目标，未实测；所有数据须绑定模型、设备、线程、设置和场景。

| 指标 | 定义/建议 |
| --- | --- |
| ASR 识别 | 固定 norm 的 CER/WER、专业热词精确率/召回/误插入、临时文本编辑距离或次数 |
| ASR first partial | 标注语音起点 → SDK 首个非空临时事件，报告 p95。宿主另测实际显示耗时，有界面时保留首字显示 p95 ≤500 ms 的目标。 |
| ASR final | 句末 → 最终 model/application 文本，p50/p95；清理延迟分开 |
| ASR RTF | 固定离线流式配置实际计算耗时 / 音频长度，指定 CPU 目标 ≤0.2；实时队列延迟另测 |
| TTS TTFA | request → first PCM，warm engine 建议 ≤100ms；实际可听的输出延迟另测 |
| TTS 质量 | 发音、自然度、音色、连贯性人工听测，独立 ASR 作为辅助；RTF、截断及 underrun |
| Barge-in | 真打断起声 → 送播暂停，目标 ≤150 ms。另记最终停止延迟及误暂停率 |
| EOT | 真话轮结束 → decision；在固定误抢话率预算（例如 5%）下比较等待延迟、分语言和类别 |
| End-to-end | 真实话轮结束 → 首次可听回复；拆分决策、Responder TTFT、分段、TTS、输出缓冲 |
| 运行时 | CPU/RSS、冷/热加载、可测功耗、underrun、queue high-water、60 分钟无持续增长 |

每次报告 p50/p95/p99、分组、样本数及例外；不能将模型推理耗时等同实际接话和可听语音延迟。使用固定 benchmark、录制双声道与真机/真人交互验证。

## 5. 实际实施顺序

### 首次集成和并行开发

#7 和 #5 共用[无权重取消用例](CORE.zh-CN.md#首个一致性用例)。以下改动分别验收。

| 改动 | 前置依赖 | 验收证据 |
| --- | --- | --- |
| M0 · #7 可移植类型与 #5 事件结构 | 初始工作区 | 公开 Rust API 的固定用例，模拟输出端、时钟与引擎。原生测试和 wasm32 核心构建。 |
| M0 · #5 Trace 与 CLI 回放 | 共用事件结构 | 版本化 JSONL 和运行清单，对比原始与回放的动作、回执计数及过期数据拒绝结果。 |
| M0 · #7 宿主 PCM 与托管音频 | 音频帧和时钟类型 | 有界采播、显式丢帧、设备恢复、真机麦克风 → WAV → 扬声器。 |
| M0 · #7 模型注册表与扩展 trait | 会话和错误类型 | 外部模拟适配器、会话隔离、加载失败重试、有界调度、取消和共享模型卸载。运行[生命周期回归用例](CORE.zh-CN.md#生命周期回归用例)。 |
| M0 · #2 C 接口设计 | Rust 所有权及事件契约 | 记录句柄和缓冲区生命周期、版本检查、`Busy`、`InUse`、送播拦截确认和独立的资源释放等待接口。 |
| M1 · #3 ASR 和 #6 TTS | M0 音频、注册表和 Trace | 独立 Rust 调用方与 CLI 分别运行锁定版本的引擎，分开验证底层和托管路径。 |
| M1 · #2 C 兼容性验证 | C 接口设计与共用用例 | 编译最小 C 调用程序，验证创建、输入、读取、取消和释放，与 Rust 用例结果对照。 |

| 启动条件 | 可并行的工作 | 进入下一阶段的证据 |
| --- | --- | --- |
| 共享事件用例合入 | M0 · #7 设备采播与模型清单、#5 JSONL 记录和回放、#2 平台验证 | 固定用例回放与故障测试，桌面和 wasm32 核心 CI，真机麦克风 → WAV → 扬声器及队列统计 |
| M0 音频和事件接口可用 | M1 · #3 TinyASR 与听写 SDK、#6 原版 NeuTTS（T0）各用独立工作树。分别用公开 Rust API 和 CLI 驱动。 | 文件和麦克风识别、修订与提交测试。流式 PCM、真实播放与队列压力下取消。分别记录 Trace 和机器配置。 |
| 两条真机链路跑通 | M2 · #4 接入 AEC、离线 Mock Responder 和双工控制 | 可重现的 Mock 回放、真实回声与打断恢复、60 分钟稳定性测试。Mock 路径通过后再接可选流式 LLM。 |
| 级联已有实测 | M3 · #5 纳入经授权的中文和中英混合用例，冻结 B0、评价器、数据划分与运行清单 | 干净检出可复现三类基准报告，保留 B0 回滚路径 |
| B0 和评价器已冻结 | M4 · #8 在隔离工作树中用开发集依次评估 ASR、混读、话轮和调度候选 | 独立留出集审查、必要的真人听测及可复现的负结果 |
| 对应平台实测与权利审查完成 | M5 · #2 按已验证的组合分别打包 | 真机能力矩阵、MIT 许可证、依赖与资产声明 |

### Windows 可行性验证

基准机采用 Windows 11 x64、Core i7-12700H、32 GiB 内存、CPU 推理和 WASAPI。GPU 加速后续单独评估。[当前实测](VALIDATION.md)

- **采播** — 分别测量采集和送播。WASAPI 通过缓冲估算播放时间，Trace 应标注估算值并直接记录播放队列欠载次数。[CPAL 时序](https://github.com/RustAudio/cpal/blob/371bcadeaae13d0f8f05a78da10f324c745fa83c/src/host/wasapi/stream.rs#L1092)
- **回声消除** — 桌面端使用 Rust 移植版 Sonora 0.3.0。10 ms 合成环回测试通过，真实扬声器泄漏、设备变化和双讲仍需现场测量。[DSP 配置](AUDIO.md#echo-cancellation-on-a-dsp-worker)
- **语音合成** — 缺少 Clang 时上游顶层构建可能跳过 Mini 1。先直接对 `runtime/` 使用 `-T ClangCL -DNEUTTS_SHARED=ON -DNEUTTS_TELEMETRY_DEFAULT=-1`，加载 DLL 调用 `neutts_version()` 后再验证权重。[顶层检查](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/CMakeLists.txt#L38) · [编译要求](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/runtime/CMakeLists.txt#L73)

### 开发和演示宿主

桌面和 Web 演示端都是 SDK 的可选调用方。围绕待测的运行时能力安排演示，单独记录宿主结果。发现运行时问题时，补充可在 SDK 层复现的用例。首版演示界面支持英文、简体中文和繁体中文，默认跟随系统，可手动切换。本地记住上次识别语言，界面、识别与合成语言分别设置。

Web 演示端验证 WASM 绑定、Worker 和 AudioWorklet，实测浏览器麦克风授权、本地识别与取消。Windows WebView 调用原生 Rust 推理，其结果归入原生集成验证。[平台验证](#m5--跨平台-sdk移动设备浏览器与授权)

#### 桌面参考应用

Windows 桌面应用采用 **Longbridge Native Shell（NSH）+ WebView2**。NSH 宿主进程直接嵌入 Rust 语音 SDK，Rust 管理采播、PCM 缓冲、模型会话和取消。WebView 加载 Vite 在本地构建的 React 19 界面，使用 TypeScript、TanStack Router、Tailwind CSS 和 shadcn `--base ui-sdk`。初始化时锁定前端依赖和 CLI 版本。[ADR 0002](adr/0002-native-shell-desktop-host.md) · [shadcn CLI 支持](https://github.com/shadcn-ui/ui/blob/00d00f6a6c64c5854dcfa5be1351d9f00c57383c/packages/shadcn/CHANGELOG.md#4240) · [UI SDK](https://ui-sdk.dev/docs)

首次集成将 NSH 固定到 `152dd3098499afd415371adbff4e603ac2efea47`。在第一个 WebView 注册 `app-assets://app/`，应用内路由返回打包的页面入口。验证离线启动和嵌套路由刷新。v0.11.1 标签文档只描述了子资源加载。[本地页面](https://github.com/longbridge/nsh/blob/152dd3098499afd415371adbff4e603ac2efea47/website/docs/web-view-and-video.md#L365-L402) · [标签文档](https://github.com/longbridge/nsh/blob/9b9260cd8ce04e797729e424c6188f79715bce85/website/docs/web-view-and-video.md#L311-L362)

通过 NSH 消息桥传递经校验的命令和版本化事件。界面接收转写修订、限频电平、送播进度、错误和取消状态，PCM 留在 Rust 侧。测试界面处理滞后、取消后事件迟到、采播中退出。Windows 进程退出前完成会话清理。[消息通信](https://github.com/longbridge/nsh/blob/152dd3098499afd415371adbff4e603ac2efea47/website/docs/web-view-and-video.md#L206) · [Windows 生命周期](https://github.com/longbridge/nsh/blob/152dd3098499afd415371adbff4e603ac2efea47/website/docs/windows.md#L154-L161)

#### 演示覆盖范围

| 分区 | 首批可用流程 | 后续能力 |
| --- | --- | --- |
| Playground | 听写、整理预览、手改保护、审阅、提交和草稿朗读。[实时对话](DESKTOP.md#realtime) 与 CLI 共用 M2 运行时，支持本地复述、固定回复或流式模型。 | 真机打断、回声和播放延迟实测 |
| Library | 听写需要的 Models 和 Dictionary | 合成使用的 Voices |
| Developer | 实时事件、[逐轮耗时与请求上下文](LIVE.md#timing-a-reply)、推理信号、取消与可选的完整送播历史。[LiveKit 实现对照](LIVEKIT.md) | Benchmarks 和 Replay 复用 CLI 产物 |
| Settings | 音频设备、可选快捷键和 [Claude Code、Codex、Pi 模型配置](DESKTOP.md#model-settings) | 实际服务与硬件验证 |

编辑器演示临时与稳定文字、原始和整理文本对照、暂停、恢复、撤销、重做和手动提交。用户可以主动把修正加入词典，后续可支持从项目术语、Markdown 和代码标识符导入。

编辑器之后，通过独立适配器验证 **Windows 全局按住说话**。按下可自定义的快捷键时记住当前目标，开始采集，悬浮窗显示波形和临时文字。松键后完成识别与整理，复核原输入框仍有焦点、可编辑且未受保护后自动回填一次。焦点变化时保留草稿，Esc 取消本次输入，Compose 始终先预览再确认。[提交规则](adr/0001-separate-recognition-from-submission.md)

NSH 通过 `WM_HOTKEY` 上报一次全局按键。Windows 适配器还要在其他应用持有焦点时检测松键。真机覆盖松键顺序、锁屏丢失松键事件、浮窗焦点、目标切换、受保护字段、取消、剪贴板变化及迟到替换。[NSH 快捷键实现](https://github.com/longbridge/nsh/blob/152dd3098499afd415371adbff4e603ac2efea47/crates/nsh-platform-windows/src/global_shortcut.rs#L1-L14)

视觉参考 ElevenLabs Playground。中央留给正文，侧栏放设备和音色，紧凑的播放控制区显示实时波形。临时文字与稳定文字样式可辨，播放高亮跟随实际送播进度，按需展开事件详情。波形复用当前采集会话的电平，打开页面时避免重复申请麦克风。[Playground](https://elevenlabs.io/docs/eleven-creative/playground/text-to-speech) · [波形组件源码](https://github.com/elevenlabs/ui/blob/ab51fc716103525ec3746b4ec70cd868aae3a34c/apps/www/registry/elevenlabs-ui/ui/live-waveform.tsx#L255)

### 本地开发

主检出目录下的 `.references/` 存放按第 3 节及桌面应用计划所列提交稀疏检出的参考源码，`.worktrees/` 放并行开发分支，两者均由 Git 忽略。适配器从锁定的依赖清单构建，以便其他机器复现。共享协议合入 `main` 后，再按实际任务创建 `.worktrees/3-asr` 和 `.worktrees/6-tts` 等工作树。[参考源码检出和工作树命令](PLAN.md#local-development)

本地 Rust 开发使用 [huacnlee/cargo](https://huacnlee.github.io/cargo/zh-CN/)。Windows x64 的 v0.103.0-6 MSVC 压缩包校验后解至主检出的 `local-data/tools/huacnlee-cargo/0.103.0-6/`，各工作树可在当前 PowerShell 会话中启用。该版本共享编译中间产物，并忽略 `--target-dir`。各工作树将 Trace 和基准结果留在各自的 `runs/` 下。[校验值及启用命令](PLAN.md#local-development) · [构建行为](https://github.com/huacnlee/cargo/blob/v0.103.0-6/README.md#what-changes)

CI、正式基准（含 B0）和发布统一使用官方 Rust/Cargo 1.98.0。安装该版本后使用 `rustup run 1.98.0 cargo` 显式调用。每次运行清单记录所用工具链的 `cargo -Vv` 和 `rustc -Vv` 输出。

## 6. 隐私、可复现与项目边界

宿主在本地持久化词典、模型设置和用户偏好。未提交草稿只保留在当前会话。听写历史默认关闭，默认诊断只保留本地匿名性能统计。保存原始音频、启用文本历史和采集完整调试 Trace 分别需要用户主动选择。云同步留待后续决定。可复现测试使用合成或获授权的输入及版本化清单。

固定依赖 lock、模型与数据 checksum、配置、线程、运行环境和 seed。使用公开合法 fixture 与独立数据集；默认本地处理音频，录音保存、研究数据采集与发送至云端均需显式授权；凭据/模型/个人语音不得提交 Git。关闭可以关闭的引擎遥测。不要在加载网页时自动启动麦克风；声音克隆必须获得声音主人授权，首期不做克隆产品。

Speech Runtime 自研代码和文档采用 [MIT 许可证](../LICENSE)。Issue 中标出上游源码提交，另行锁定模型版本并校验权重。分发时按 M5 要求逐项核查实际组合。

所有阶段以可运行证据和清晰的负结果为准。英文规范为主版本，每次实质改变架构或任务必须同步中文说明。
