# Make the embedded runtime independently verifiable

The Rust runtime and SDK are the deliverable. Keeping recognition revisions, cancellation, render accounting and turn policy in reusable Rust code lets an embedding application reproduce the behavior observed in a benchmark or demo. The CLI, desktop and Web hosts consume those contracts and own their platform interactions.

## Consequences

Core acceptance runs through the public SDK and CLI with deterministic fixtures and the required real audio tests. A browser or desktop demo provides additional platform evidence. A host-specific failure affects that host’s capability claim, and any underlying runtime defect gets a regression case at the SDK boundary.

[Runtime and hosts](../PLAN.md#runtime-and-hosts) · [Desktop integration](0002-native-shell-desktop-host.md)
