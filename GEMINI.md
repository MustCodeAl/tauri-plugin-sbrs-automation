# GEMINI.md

Primary repository instructions for Antigravity (`tauri-plugin-sbrs-automation`, Rust `1.101`, `edition = "2024"`, Bun + TypeScript, `MIT OR Apache-2.0`).

## Architecture

Tauri v3 automation plugin exposing an authenticated loopback W3C WebDriver endpoint (`src/`), TypeScript webview bridge (`src/bridge.ts`), optional `cdp` and `stealth` features, and example profile manager app (`examples/tauri-profile-manager/`).

## Workflow

- **Mise tasks first**: Check `mise tasks ls` / `mise.toml` and run `rtk mise run <task>` (`mise run gate`, `mise run unsloppy-changed`, `mise run unsloppy-gate`) instead of raw script invocations. Register any new reusable project script under `scripts/` or `tools/` in `mise.toml`.
- **Tests**: Always use `rtk cargo nextest run` for Rust tests (reserve `cargo test --doc` strictly for doctests) and `bunx tsc --noEmit` for `src/bridge.ts`.
- **Tool priority**: Use TokenSave MCP (`tokensave_read`, `tokensave_search_batch`, `tokensave_multi_str_replace`) over whole-file reads or shell search.
- **Rust quality**: Zero bare `.unwrap()` (even in tests; use `.expect("reason")` or `?`), no `#[allow]` or shortcut `#[expect]`, pass `cargo fmt --all -- --check`, `cargo clippy --all-targets -- -D warnings`, `cargo deny check`, and `unsloppy check --changed --strict`.
- **Git**: Single-concern conventional commits without AI trailers. Never stage `.unsloppy/` or force-push.
