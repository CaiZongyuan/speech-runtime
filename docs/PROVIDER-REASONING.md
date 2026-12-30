# Reasoning in realtime replies

The desktop uses Claude Code, Codex and Pi as configuration sources. Rust posts directly to the selected URL. A gateway can remap models, rewrite options or filter events. The monitor shows the origin contacted by the runtime. Confirm upstream routing with the gateway's usage metadata. [Provider selection](DESKTOP.md#model-settings) · [HTTP requests](../crates/speech-runtime/src/responder/http.rs) · [Desktop state](../apps/desktop/native/src/live/realtime.rs)

The original desktop client omitted reasoning controls. **Voice-first replies** now requests concise spoken replies and sets low effort on the three documented GLM IDs below, including provider-prefixed IDs. Other model IDs retain provider-selected effort. The local waiting state alone cannot establish that a model is reasoning. **Monitor** shows request options, stream milestones and reported reasoning token counts separately. The only reasoning data exposed to consumers is timing and counts.

## Request controls

- **Zhipu and Z.ai Chat Completions.** `glm-5.3-flash`, GLM-5.3 and GLM-5.4 require thinking. Standard API `reasoning_effort` accepts `low`, `high` or `max` (default). Use `low` for speech. `thinking.type=disabled` raises an error. GLM-5.2 decides dynamically by default and allows `disabled` or effort `none`/`minimal` to skip thinking. `clear_thinking` controls prior turns. [Exact model](https://docs.bigmodel.cn/cn/guide/models/vlm/glm-5.3-flash) · [Z.ai controls](https://docs.z.ai/guides/capabilities/thinking) · [Chat schema](https://docs.z.ai/api-reference/llm/chat-completion)
- **GLM Coding Plan.** Use `reasoning.effort` for Responses and `output_config.effort` for Anthropic-compatible Messages. Z.ai documents a `max` default and maps `thinking.type=disabled` alone to `low`. For 5.3-Flash, 5.3 and 5.4 the plan maps `none`/`minimal` to `low`. Zhipu’s generic Responses guide says these values skip thinking, conflicting with its model-specific rules. Opt-out on that route remains unverified. [Plan fields](https://docs.z.ai/devpack/latest-model) · [Model rules](https://docs.bigmodel.cn/cn/guide/capabilities/thinking) · [Responses guide](https://docs.bigmodel.cn/cn/guide/develop/responses/introduction)
- **OpenAI Responses.** `reasoning.effort=none` works on supported models. GPT-5.1 defaults to `none` and GPT-5.5 to `medium`. `reasoning.summary` controls disclosure. [GPT-5.1](https://developers.openai.com/api/docs/models/gpt-5.1) · [Reasoning](https://developers.openai.com/api/docs/guides/reasoning)
- **Anthropic Messages.** Sonnet 4.6 defaults to off and accepts `thinking.type=adaptive` or `disabled`. Opus 5.6 defaults to adaptive and rejects `disabled`. `output_config.effort` scales the whole reply. [Model matrix](https://platform.claude.com/docs/en/build-with-claude/thinking/reference/configuration)

## Streaming evidence

Record event types, token counts and time to first answer text. A positive reasoning count confirms reported usage. Missing signals leave thinking unknown. Keep reasoning payloads out of logs and TTS.

| SSE protocol | Reasoning signals when present | Send to TTS only |
| --- | --- | --- |
| [GLM Chat](https://docs.bigmodel.cn/api-reference/模型-api/对话补全) | Nonempty `delta.reasoning_content` or `usage.completion_tokens_details.reasoning_tokens` | `choices[0].delta.content` |
| Responses · [OpenAI](https://developers.openai.com/api/docs/guides/streaming-responses) · [Zhipu](https://docs.bigmodel.cn/api-reference/response/创建-response) | `reasoning` items, `response.reasoning_*` events or `response.usage.output_tokens_details.reasoning_tokens` at completion | `delta` from `response.output_text.delta` |
| Messages · [Stream](https://platform.claude.com/docs/en/build-with-claude/streaming) · [Usage](https://platform.claude.com/docs/en/build-with-claude/thinking/pricing) | `thinking`/`redacted_thinking` blocks, `thinking_delta` or `usage.output_tokens_details.thinking_tokens` | Initial `text` block content and `delta.text` for `text_delta` |
