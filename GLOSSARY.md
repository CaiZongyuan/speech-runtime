# Speech Runtime

Speech Runtime covers dictation, speech playback and conversations in which either participant can speak while the other is talking.

## Language

### Speech processing

**Speech engine (语音引擎)**
A provider of a speech capability such as recognition, synthesis or speech detection.

**Speech model (语音模型)**
A specific set of learned parameters a **speech engine** uses for a capability. Several **speech sessions** may share the same model.

**Speech session (语音会话)**
One continuous interaction with its own stream history, settings and progress. A conversational session may span many **turns** and **generations**.

### Dictation

**Provisional text (临时文本)**
The current best reading of speech that the recognizer is still interpreting. Each reading supersedes the previous one for the same span.

**Stable text (稳定文本)**
Words the recognizer has accepted in the current reading. A later full-context revision may still correct them.
_Avoid_ — Final text, submitted text

**Draft (草稿)**
The editable wording the user reviews, including any corrections to the recognizer’s reading.

**Protected edit (受保护的手动修改)**
A user change to a **draft** that takes precedence over later recognition and cleanup. An overlapping correction is a suggestion until the user accepts it.

**Dictionary entry (词典条目)**
A term with a preferred spelling, possible aliases, recognition hints and pronunciation guidance. The user can make it available globally or within a project.

**Verbatim (原始)**
A rendering of the speaker’s words including repetitions and filler words.

**Clean (智能整理)**
A rendering that preserves meaning while tidying punctuation, formatting, fillers and known terms. This is the default dictation mode.

**Compose (语义润色)**
A proposed rewrite of a **draft**, requested by the user and subject to review before acceptance.

**Submission (提交)**
The user’s acceptance of a specific version of the **draft** for its destination. A later correction to submitted wording requires an explicit edit.
_Avoid_ — Commit, recognition finalization

**Push-to-talk dictation (按住说话)**
A dictation gesture that begins when the user presses a shortcut and ends when they release it. The resulting **draft** is intended for the field where the gesture began.

**Dictation history (听写历史)**
The collection of past dictation texts a user chooses to keep locally across sessions.

### Conversation

**Utterance (语句)**
A stretch of speech the recognizer groups together. Its end (EOU) can occur during a **turn**.

**Turn (话轮)**
One participant’s contribution to a conversation, potentially spanning several **utterances**. Its end (EOT) is the point at which the participant yields the floor.

**Generation (回复代次)**
One attempt to produce a reply to a **turn**, including its text and speech. A restarted reply is a new **generation** even if the user’s words are identical.

**Backchannel (附和)**
A brief acknowledgment that leaves the current speaker’s **turn** open.

**Barge-in (打断)**
An attempt to take the floor while a reply is playing. A brief “嗯” can be a **backchannel** or the start of a **barge-in**, depending on what follows.

### Playback

**Generated speech (已合成语音)**
The audio produced for a **generation**, including any portion still waiting to play.

**Rendered speech (已送播语音)**
The portion of **generated speech** delivered to the output device after volume changes, pauses and cancellation. The time it reaches a listener may still be uncertain.
_Avoid_ — Heard speech

**Render receipt (送播回执)**
An account of which part of a **generation** reached the output device and when. It distinguishes **rendered speech** from audio still waiting to play.

**Fast pause (快速暂停)**
A temporary silence while a possible **barge-in** is assessed. The current **generation** can resume.

**Cancellation (取消)**
The irreversible invalidation of a **generation**. Any speech still waiting for playback is discarded.

**Output cutoff (送播拦截)**
The point after which a cancelled **generation** can contribute no further **rendered speech**. Audio already delivered to the device may still be audible.

**Engine release (引擎资源释放)**
The point at which a **speech engine** has finished a request and released the resources held for it. Other **speech sessions** may continue using the same **speech model**.

### Evaluation

**Causal replay (因果回放)**
A reconstruction of a **speech session** in which each decision sees only the observations available at that point in the original interaction.

**T0 (原始合成基线)**
The original NeuTTS reading of a passage, used as the reference for pronunciation comparisons.

**B0 (级联基线)**
The reference behavior of the complete speech interaction, from user speech through reply playback. Once frozen, it is the common point of comparison for candidate improvements.
