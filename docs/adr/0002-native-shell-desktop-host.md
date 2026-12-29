# Host the React editor in Native Shell with an in-process Rust runtime

The Windows app will use Longbridge Native Shell (NSH) for windows and system input, with WebView2 rendering a bundled React editor. This keeps the browser component ecosystem available while the NSH host embeds the speech SDK directly for offline use. Rust owns device clocks, PCM and cancellation so a delayed UI update cannot stall playback or capture.

## Consequences

The Windows app requires WebView2. Its message bridge carries controls and observations. The CLI calls the same SDK independently, and NSH dependencies stay in the desktop app. A service adapter can be added for clients that need a separate process.

[NSH on Windows](https://github.com/longbridge/nsh/blob/152dd3098499afd415371adbff4e603ac2efea47/website/docs/windows.md) · [Bundled pages](https://github.com/longbridge/nsh/blob/152dd3098499afd415371adbff4e603ac2efea47/website/docs/web-view-and-video.md#L365-L402) · [Desktop plan](../PLAN.md#desktop-reference-app)
