# Speech Runtime — v0.1 详细开发计划

[English](PLAN.md) · [主 Roadmap #1](https://github.com/CaiZongyuan/speech-runtime/issues/1)

日期：2026-12-29。状态：实现前技术规范，所有性能指标均为拟议目标而非已完成结果。英文版为工程决策主版本，中文版本同步维护。

## 1. 项目定位、范围与设计原则

Speech Runtime 是一套通用、可嵌入的语音基础设施，不是专用语音助手，也不是新的模型训练平台。首期为真实的智能语音输入和全双工对话服务：

1. 智能流式语音输入：说话 → 临时文字 → 二次识别修订 → 保守文本整理 → 用户确认/提交。面向中文及英文科研、编程和专业术语输入；应提供热词、上下文与原始识别结果。
2. 流式 TTS：接收完备文本或来自上游的增量分段，尽快生成 PCM 并播放；可以随时停止；记录生成词和实际播放进度，重点量化中文句子读英文的质量。
3. 全双工：持续听取麦克风，同时播放 Agent 语音；根据实际回声消除后的语音、ASR 与话轮特征决定接话、等待、暂停、继续或打断。LLM 可以是任意本地/远程 API，也可以用确定性 Mock Responder；不依赖特定 Agent Runtime。

原则：Rust 优先、CPU 优先、Local-first、Streaming-first、模型可替换、可嵌入、可取消、可观测、可复现。共享逻辑从一开始保留 WASM 编译能力，不在共享核心强制引入 Tokio、原生音频设备或 C++ 模型；已有 Rust/C/C++/ONNX 高性能推理内核优先复用，不需重写 ggml 或重新训练语音模型。Python 可以用于科研分析与独立评价，不能成为原生部署的硬依赖。

首期排除：新模型训练、完整 Agent 工作台、视觉持续感知、电脑控制、多 Agent 编排、全部 OS 的系统级输入法、商业化声音克隆服务和在线无审查自修改算法。

## 2. 架构

```mermaid
flowchart LR
    Mic[麦克风] --> Audio[音频设备 / DSP / AEC]
    Audio --> ASR[TinyASR / 可替换 ASR]
    Audio --> Turn[快速 VAD + 话轮模型]
    ASR --> Doc[文本修订 / 优化 / 输入法]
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
    speech-audio/    # CPAL、重采样、AEC、ring buffer
    speech-asr/      # Session、热词、修订、文本优化
    speech-tts/      # 文本前端、分段、流式合成、播放状态
    speech-duplex/   # 话轮、打断、异步取消、Responder
    speech-runtime/  # SDK 门面与宿主调度
  engines/
    tinyasr/         # 可选原生 Rust 适配
    neutts/          # 可选 C ABI / C++ 推理
    sherpa/          # 替代 / 比较引擎
    euphon/          # 神经话轮模型对比
    duplexturn/      # 神经话轮模型对比
  bindings/          # C ABI、WASM、Swift、Kotlin/JNI
  apps/              # CLI 优先、dictation、playground
  models/manifest.toml
  benchmarks/        # 数据集锁、独立评价、固定 fixture
  lab/               # replay、实验、候选和报告
  docs/
```

这是计划结构而非现有代码。避免过早拆分过多 crate；只有平台依赖、模型依赖、所有权或测试边界足够独立时再拆分。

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

全双工保持相互独立的状态：Capture（停止/活跃/故障）、Turn（收听/候选结束/确认）、Response Job（空闲/生成/取消）、Output（静音/播放/暂停）。旧代次的 Token、PCM 不能进入当前代次。用户打断先快速暂停/降低音量，再决定撤销还是恢复。已交付语音历史依据播放游标，而非 TTS 已经生成的文字。

### 2.3 建议 API 与事件

规划 `SessionId`、`UtteranceId`、`GenerationId`、`SegmentId` 等显式 ID；`AudioFrame` 包含采样率、声道、样本偏移、单调时间与 discontinuity。事件包括 Partial、Commit、ReplaceDraft、EndOfUtterance、TurnAction、TextDelta、PcmChunk、GeneratedWord、RenderedThrough、Cancelled、DeviceDiscontinuity、Fault。每种事件实际携带 Payload、源时间与版本；接口在 M0 实现。

ASR、TTS 与 Duplex Session 均可独立使用。SDK 原生 API + C ABI；C ABI 通过 opaque handles 管理所有权、错误、版本和取消；WASM 绑定纯核心和兼容引擎。HTTP/Axum 等只是可选服务适配层。LLM 和 Pi Durable 等独立 Responder 插件不应成为仓库核心依赖。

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

## 3. 开发任务、里程碑和验收

主 Issue [#1](https://github.com/CaiZongyuan/speech-runtime/issues/1) 维护全局追踪。以工作包的验收和证据为完成条件，不因 Demo 看起来有效就将所有平台标记为支持。M0 先开始 Trace/fixture，M1/M2 得到可运行基线，M3 冻结基准，M4 才进入 HL；跨平台设计从 M0 开始，发布从 M5 逐平台验证。

### M0 — Rust Core、Audio、CI

追踪 [#7](https://github.com/CaiZongyuan/speech-runtime/issues/7)。先做最少的共享基础设施，不做完整 UI。

- [ ] Cargo Workspace、必要 crate 与可选 features；支持假模型、假采播设备。共享纯核心能编译 wasm32，不依赖原生 FFI。
- [ ] Typed IDs、时钟/sample offset、Audio Frame、事件、能力描述、错误、取消、文本版本协议；定义音频缓冲所有权与跨线程生命周期。
- [ ] CPAL 设备枚举/选择、采录、播放、采样格式转换、重采样与混音。记录漂移、underrun/overrun，设备丢失后显式重启。
- [ ] 有界预分配 SPSC Ring Buffer，回调线程无推理、阻塞锁或网络。过载不能静默跳过时间；记录 discontinuity。限制独立 worker 的线程资源。
- [ ] WebRTC APM 可选原生适配，10ms 帧，真实 render 参考及延迟对齐；先 WAV loopback 再 Live。根据宿主是否已提供 AEC 防止重复处理。
- [ ] 模型 Manifest：仓库/权重 revision、SHA-256、量化、大小、语言、采样率、引擎 commit、license、前端数据/decoder/voice/VAD。下载由用户触发、校验后可离线；私有音频/权重/Token 不入库。
- [ ] 基础 CLI（拟定）`speech devices`、`speech record`、`speech play`、`speech models list/verify`。
- [ ] fmt、clippy、tests；桌面 Windows/macOS/Linux 与 wasm32 CI。无权重 CI 通过固定 fixture，真机性能单独记录。

验收：真实桌面麦克风→WAV、WAV→扬声器；模拟设备验证溢出、时钟、错误和清理；可复用的跨平台核心与模型锁，不依赖私有资产即可进行硬件无关测试。

### M1-A — Streaming ASR 与智能语音输入

追踪 [#3](https://github.com/CaiZongyuan/speech-runtime/issues/3)。

**核心要求：复用 TinyASR 的真实能力，不重复实现其二次解码。** 上游 Session::push 接收 16kHz PCM，内部 40ms 帧，320ms 流式 greedy 与有左上下文的 full-context 重解码。单语言 Session 不能宣称任意中英混合识别。

- [ ] 固定 TinyASR 代码/权重版本；实现 Rust 模型/Session 句柄和可选 C ABI。明确 beam、线程、语言、VAD、模型资产及错误。
- [ ] `speech asr --file` / `--mic --language zh/en`；实时 partial/commit/eou、词时间戳与 join，finish 后产出 final。底层原始识别保留，与文本编辑器分开。
- [ ] 事件合并：`Commit` 是新增稳定词，`Partial(open, tail)` 是替换临时范围，`Replace` 是 tinypar 结束时可能全量替换前文。应用内暂存可修订；已插入其他应用中的文本不能静默被全量替换。实现 monotonic revision、去重、乱序丢弃、暂停、结束和取消。
- [ ] 热词：支持显式词/短语以及加权上下文来源；限定数量、优先级、有效期、来源和 score，固定/动态测试对比。上游 ContextGraph 使用 Aho-Corasick BPE token 路径，默认分数 1.3，拒绝单 token 热词；只在支持的 full-context beam search 生效，不保证初始 streaming greedy 识别立即改变。记录缺席热词时的错误插入率。
- [ ] 文本整理分层：Verbatim 保留所说内容；Clean 做保守去口头语、标点、大小写、数字/单位和词典修正；Compose 必须显式请求、可预览差异。先规则和词典，可选低置信度时向 LLM 请求修订，云端必须 opt-in。保留人名、否定词、数字、专业术语和代码，禁止虚构内容；失败回退 raw。
- [ ] Dictation 编辑器：临时文字与稳定文字视觉区分；实时修订、暂停、结束、取消和撤销；查看原始/整理文本，用户确认提交。先应用内，再实现 OS 的全局快捷键、剪贴板/IME。
- [ ] 中英混合识别 Spike：对 TinyASR 的 zh/en Session 与 sherpa-onnx 双语 Zipformer/Paraformer 进行真实对比；LID 不能直接解决句内 code-switching。

验收：实时输出可稳定修订，无重复、乱序和静默覆盖；测试 CER/WER、专业热词精确率/召回、错误插入、首字与 final 延迟、修订次数、清理延迟、内存、RTF，保留原始输出作为参照。Clean 不破坏语义、专名或数字。建议指定测试设备首个临时文字 p95 ≤500ms，需实测。

### M1-B — 流式 TTS 与中英混读

追踪 [#6](https://github.com/CaiZongyuan/speech-runtime/issues/6)。

- [ ] NeuTTS Mini 1 C API 可选原生适配层：RAII、model/voice/audio 资源回收、Error、跨 FFI 回调生命周期、安全数据拷贝、Telemetry 默认关闭。一个 Model 同时只能执行一个合成；实际架构不共享可变 Session。
- [ ] 流式 `neutts_synthesize_stream` / `neutts_synthesize_stream_words`；24kHz float PCM；回调返回 0 取消；词级时间戳与 PCM 均绑定代次/片段，播放游标独立。命令行支持文件与实际播放。不无限积累 waveform；有界队列、限流、背压。
- [ ] 上游每次调用接收完整文本且最长约 30s，所以自研 text segmenter：识别句界/短语、缩写、小数、代码、长度与等待时间；LLM Token stream 先入缓冲再产生文本片段。输出流式不等于无界输入流式。
- [ ] Cancel：回调停止合成，丢弃该代次未播放 PCM，拒绝所有迟到 chunk，旧 LLM Token 也不能继续发声。根据 actual render cursor 估计播放到的词，记录设备缓冲及不确定性。
- [ ] 建立中英混读语料：普通英文词、缩写 API/GPU、PyTorch/AlphaFold 等大小写混合、版本号、5 mg/mL 数值单位、代码名与人名；不同类型分别指定应按单词读还是拼读。
- [ ] T0 原始 NeuTTS；T1 保留拉丁字母 run；T2 发音词典与缩写判别；T3 混合 G2P（仅模型符号兼容时）；T4 分段多语言合成及跨段音色、韵律检查。保持最小改动和源码可追溯；如确实验证则考虑提交上游。若修复前端不能自然中英混读，记录负结果而非宣称修复。
- [ ] 可选多语言 sherpa-onnx TTS 对比；NeuTTS 浏览器原生部署单独做 Spike，不阻塞原生 baseline。

验收：流式 PCM 连续可播放，取消能立即清理，超长文本显式分段/错误，不出现过期音频；测冷/热启动、引擎 TTFA 与首次可听分开、RTF、实际停止延迟、CPU/RSS 和并发 ASR 影响。混读测试输出原文、期待读法、规范化/G2P、模型/音色/seed、音频及人工听测；独立 ASR 只辅助评估内容准确度，不能等同音色自然度。建议入口 warm TTFA ≤100ms（设备特定目标）。

### M2 — 异步全双工级联 Baseline

追踪 [#4](https://github.com/CaiZongyuan/speech-runtime/issues/4)。依赖可运行的 ASR、TTS 与音频核心。

- [ ] ASR 持续捕获，不因 Agent 说话而停止采集。实际播放 reference 做 AEC，检测扬声器 echo-only、headset、speaker、double-talk、噪声、设备切换。必要时使用宿主 AEC 并记录能力，不重复处理。
- [ ] 快速打断通道与 320ms ASR 分离：AEC 后 VAD/能量触发临时 pause/duck，随后结合语音持续时间、文本和策略判断是真实打断还是短附和/咳嗽；错误暂停要及时恢复且不重复播放。
- [ ] B0 最小实现：TinyASR EOU + 静音 fallback；固定 VAD 与状态机。动作 WAIT、PREFILL（B0 默认不启用）、COMMIT/RESPOND、PAUSE、RESUME、CANCEL/BARGE_IN、BACKCHANNEL，记录决策原因/版本/阈值。ASR 句子冻结不等于用户话轮已结束。
- [ ] Capture/Turn/Response/Output 独立状态；turn & generation ID；取消 responder、TTS、播放队列，丢弃迟到 token/PCM，Fast path 和 Confirmation path 独立。对话历史尽可能基于实际已经播放的内容。
- [ ] 可取消 Responder：确定性 Mock fixture、可选 HTTP 流式文本模型；可适配 Pi 等运行时而不绑定其实现。预生成文本不触发副作用工具；意图确认后才允许上层请求真实动作。
- [ ] Duplex CLI/Playground 显示实时文本、听/说状态、话轮分数、生成与渲染词、取消事件和 trace。先语音，不做视觉、长期记忆、电脑操作。
- [ ] Comparator：Euphon VAD-R 的双通道 20ms，DuplexTurn Nano 的 40ms 接口；验证实际 ONNX 文件、缓存、heads、输入采样率、语言、输出、状态更新和 license。浏览器 EOU demo 不代表双通道 barge/backchannel 全部验证。模型需持续上下文时不得随意停止；测试神经模型与 B0 的公平比较。

验收：能边说边听；受控 echo-only 不自行触发回复；不中断简单附和或正常思考；用户真正打断可以停止播放且旧代次不会复活。覆盖 user continuation、暂停、重叠、取消竞态、设备错误、Responder 异常与断线。Mock 可确定性 replay。测 false cutoff、endpoint wait、barge-in P/R、false interruptions、onset→pause/stop、EOU→可听回复、CPU/RSS、p50/p95；建议 fast pause ≤150ms，60分钟有界队列且无持续增长。离线 replay 和真人测试都需要。

### M0–M3 — Benchmark、Trace、Replay 和 B0 冻结

追踪 [#5](https://github.com/CaiZongyuan/speech-runtime/issues/5)。评价器与优化 Agent 分离。M0 即建立 Trace 格式、固定 fixture 和无权重测试，M3 才冻结完整实测报告。

**公开数据：**
- ASR：FLEURS zh/en、AISHELL-1、LibriSpeech，固定数据 revision、split、文本归一化；独立测试、避免训练数据泄漏。
- TTS：中英混读/数字/单位/缩写自建语料、固定参考读法、voice/seed、独立 ASR 与人工听测。
- Turn：[eot-bench](https://github.com/livekit/eot-bench/blob/40ecb13606bab9f284b71ae7ab04b6fa2345ceca/README.md)（hold/eot pause 标签，误抢话和延迟的权衡）、[TurnBench v2](https://turnbench.sesame.com/)（更严格的双通道评价）。另建真实中文、中英混合、多人/背景语音、附和、咳嗽、犹豫、重叠、扬声器回声数据；按 speaker/session/source 拆分 train/dev/held-out。

**运行和重放：**
- [ ] Dataset Manifest：来源、revision、checksum、split、许可和使用条件；只提交合法/授权的小型 fixture。真人语音/转录默认本地不留存，需明确授权才用于研究。
- [ ] 版本化 JSONL：单调时间、采样偏移、ID、采录与播放 PCM 引用（可选）、语言及 rate、临时/确认/替换版本、VAD/EOU/turn 概率、动作和原因、LLM 文本、TTS 词及真实 render cursor、取消、队列、错误和不连续事件。
- [ ] Run Manifest：commit、Cargo.lock、引擎/模型/数据及 split revision/checksum、CPU/OS、SIMD/backend、线程、配置、seed、冷/热、离线或实时时序。每次保存 metrics.json、case JSONL、trace、summary 和可选授权音频。
- [ ] 虚拟单调时钟、录制的事件与双声道 PCM 重放分开；严格按当时可见信息进行决策，禁止未来数据泄漏；模拟 jitter、backpressure、echo、打断和失败。保存期望动作作为 golden trace 测试。
- [ ] 命令（拟定）：`speech bench asr|tts|duplex --manifest ...`、`speech replay --trace ... --policy ...`、`speech compare --baseline ... --candidate ...`；退出码/输出可机读。CI 跑小 fixture，完整模型在声明硬件和可用权重的 runner 上实测。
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

追踪 [#2](https://github.com/CaiZongyuan/speech-runtime/issues/2)。不阻塞 M1/M2 的真实原生运行。

| 平台 | 首期路径 | 尚需验证 |
| --- | --- | --- |
| Windows/macOS/Linux | Native Rust + CPAL + APM + optional engines | 各设备、系统输入、Wayland、不同 CPU |
| Android/iOS | Native C ABI、JNI/Kotlin、Swift、系统音频 | 权限、路由/中断、功耗、内存、APP 生命周期；系统 IME 特有限制 |
| Browser | wasm-bindgen + AudioWorklet + worker + TinyASR WASM；ONNX Runtime Web 对比 | NeuTTS C++/ggml/中文前端数据/ICU/mmap/WASM SIMD、量化模型与音色加载；各浏览器实际能力 |

- [ ] Capability matrix：区分 validated、experimental、unsupported（含 engine 版本、OS、真实设备、后端、单/多线程、AEC 及全局输入）。不要承诺所有平台功能一致。
- [ ] C ABI：opaque handle、资源生命周期、cancel、错误码、版本；Swift/Android JNI 封装，真机验证权限、route change、中断、资源/温控。
- [ ] Web：AudioWorklet 采集和播放，Worker 运行推理；HTTPS/用户手势后获授权；SharedArrayBuffer 需要 COOP/COEP 等跨源隔离，实在不可用则使用 transferable messages、单线程/低资源路径。浏览器 AEC 与本地 APM 不重复使用。测试 Chromium/Safari/Firefox；不默认后台录音。
- [ ] NeuTTS WASM 可行性 Spike：C++/ggml 编译、前端 ICU/data、filesystem/mmap、SIMD/线程、gated models、PCM 流/取消。若未成功，显式标注本地 bridge/可选远程或 sherpa-onnx WASM TTS；网络选项需用户 opt-in。Browser ASR 可先独立发布。
- [ ] 桌面先应用内输入，再全局热键/剪贴板/IME；只有剪贴板未同时变化才恢复，用户确认目标，不向受保护字段注入。Android 使用 composing/commit；iOS 第三方键盘直接麦克风访问有限，优先主 App，不能承诺任意系统级语音输入。浏览器普通网页只应用于授权的页面字段。
- [ ] 分平台构建/发布 SDK 与 demo：Rust、C、WASM、移动端；默认不强制编译全部可选引擎。CI 与真实设备 smoke test 分离。
- [ ] 授权审查：TinyASR GPL-3.0-or-later 与 App Store 附加许可；NeuTTS Open License 1.1 与商业营收门槛、模型下载许可、runtime/第三方公告/预置声音；Euphon/DuplexTurn/ONNX 及其他引擎版本分别核查。自研代码许可证待所有者确定。适配层或动态链接不自动免除许可证义务；不擅自打包权重或接受第三方条件。

参考：[MDN AudioWorklet](https://developer.mozilla.org/en-US/docs/Web/API/AudioWorklet)、[Android InputConnection](https://developer.android.com/reference/android/view/inputmethod/InputConnection)、[Apple Custom Keyboard](https://developer.apple.com/library/archive/documentation/General/Conceptual/ExtensibilityPG/CustomKeyboard.html)、[NeuTTS License 1.1](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/LICENSE)。

验收：逐平台记录真实 validated 状态，至少完成原生桌面完整级联、浏览器本地 ASR、原生手机 audio/ASR smoke，C ABI 所有权和取消测试、WASM build 和浏览器基准；未验证 NeuTTS WASM 不作为已实现的功能。发布前明确分发组合与许可证。

## 4. 建议验收指标与定义

以下为可调整的 prototype 工程目标，未实测；所有数据须绑定模型、设备、线程、设置和场景。

| 指标 | 定义/建议 |
| --- | --- |
| ASR 识别 | 固定 norm 的 CER/WER、专业热词精确率/召回/误插入、临时文本编辑距离或次数 |
| ASR first partial | 标注语音 onset → 首次非空临时文字；p95 建议 ≤500ms |
| ASR final | 句末 → 最终 model/application 文本，p50/p95；清理延迟分开 |
| ASR RTF | 固定离线流式配置实际计算耗时 / 音频长度，指定 CPU 目标 ≤0.2；实时队列延迟另测 |
| TTS TTFA | request → first PCM，warm engine 建议 ≤100ms；实际可听的输出延迟另测 |
| TTS 质量 | 发音、自然度、音色、连贯性人工听测，独立 ASR 作为辅助；RTF、截断及 underrun |
| Barge-in | 真打断 onset → 暂停/停止 render，分别记录；fast pause 建议 ≤150ms，限制错误暂停 |
| EOT | 真话轮结束 → decision；在固定误抢话率预算（例如 5%）下比较等待延迟、分语言和类别 |
| End-to-end | 真实话轮结束 → 首次可听回复；拆分决策、Responder TTFT、分段、TTS、输出缓冲 |
| 运行时 | CPU/RSS、冷/热加载、可测功耗、underrun、queue high-water、60 分钟无持续增长 |

每次报告 p50/p95/p99、分组、样本数及例外；不能将模型推理耗时等同实际接话和可听语音延迟。使用固定 benchmark、录制双声道与真机/真人交互验证。

## 5. 实际实施顺序

1. M0：核心协议、采录、模型和数据 Manifest，CI 与无模型 fixture。
2. M1：先独立 TinyASR / original NeuTTS (T0)；快速完成 CLI 与 Dictation 编辑器，保存 raw 数据与 traces，建立首批混读 fixture。
3. M2：先 Mock Responder 的全双工级联 B0，再接可选 LLM；真实收听、AEC、暂停、取消、播放跟踪。
4. M3：冻结 B0、Benchmark、数据 split 与评估接口；输出首个可复现 ASR/TTS/Duplex/performance 报告。
5. M4：按照 ASR、TTS 混读、Turn、Scheduler 顺序开展小范围 HL；神经模型比较不预设获胜者；经过独立测试和人工审查。
6. M5：发布经过验证的 SDK、绑定、宿主和性能报告；浏览器 ASR、手机 audio/ASR 的可行性从早期验证，是否支持浏览器本地 NeuTTS 由 Spike 决定。

## 6. 隐私、可复现与项目边界

固定依赖 lock、模型与数据 checksum、配置、线程、运行环境和 seed。使用公开合法 fixture 与独立数据集；默认本地处理音频，录音保存、研究数据采集与发送至云端均需显式授权；凭据/模型/个人语音不得提交 Git。关闭可以关闭的引擎遥测。不要在加载网页时自动启动麦克风；声音克隆必须获得声音主人授权，首期不做克隆产品。

源码链接用于记录本次阅读到的技术事实；实现必须 pin package、engine 和 weights，源码提交不能替代权重校验。模型/license 选择和跨平台技术风险在各 Issue 继续验证。项目许可证需所有者确认后再确立；公开仓库不等于所有代码和模型允许任意重分发。TinyASR GPL/App Store 附加许可、NeuTTS 1.1 的商业条件（包含 100 万美元年营收门槛）需按实际组合审核。

所有阶段以可运行证据和清晰的负结果为准。英文规范为主版本，每次实质改变架构或任务必须同步中文说明。
