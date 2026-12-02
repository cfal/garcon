# Chromium all-Rust, cell 14

Pin `669db7685` + `suite-native-counterparts.json` from `da557f2d3`, runner metadata only. Bun 1.4.3; Chromium 156.0.8078.4.

[First report](chromium-all-rust.md). Local: 162 files, 150 equal, zero differing and 12 without a compared launch. No failed-both, skipped-both or partial stack.

## Original-side census

No original trace comparisons or left-side `TRACE DIFFERS`; the browser cell compares assertions, not server strict goldens.

## Native-side classification

No compared outcome differs. The 12 unpaired files are browser-only fixtures with no controller launched on either side: `chat-canvas-provider`, `chat-canvas-reconnect`, `file-draft-storage`, `native-launcher-focus`, `service-worker-cache`, `theme-bootstrap`, `theme-css-contract`, `theme-editor-contrast`, `theme-editor-font`, `theme-input-spacing`, `theme-mermaid-contrast`, and `theme-terminal-contrast`.
