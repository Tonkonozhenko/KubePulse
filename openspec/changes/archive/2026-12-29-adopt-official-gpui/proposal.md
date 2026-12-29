# Proposal

## Why

The app runs on `gpui-pre`, a third-party republication of snapshots of Zed's `gpui`, because the official crate was over a year old when the stack was chosen. That has changed: Zed released `gpui` 0.3.0 on 2026-12-09, and `gpui-kit` uses it by default since 1.0.0. Moving now replaces weekly snapshots with real releases and gives the kit's API a stability promise.

## What Changes

- `gpui-kit` goes from 0.9.1 to **1.2.0**, still pinned exactly. This brings in the official `gpui` 0.3.0 and its platform crates in place of the `gpui-pre` ones.
- Code in `kubepulse-ui` adapts to the kit's breaking changes between those versions, mainly asynchronous window opening.
- The UI stack rule in `AGENTS.md` now names official `gpui`, and no longer forbids it.
- Third-party notices are regenerated.

The project does not use `gpui-ce`, so there is nothing to remove for it. One snapshot crate stays: the kit itself still depends on `gpui-pre-macros`, which provides compile-time macros only.

## Capabilities

### New Capabilities
<!-- None -->

### Modified Capabilities
<!-- None. No specified behavior changes, so the change sets `skip_specs: true`. -->

## Impact

- `Cargo.toml`, `Cargo.lock`, `deny.toml` and `about.toml` (BSL-1.0 is allowed), and `assets/third-party-notices.txt`.
- `crates/kubepulse-ui`: `app.rs`, `log_selection.rs`, `examples/soak.rs`, dialog call sites if they need it, and the window setup in seven test files.
- `AGENTS.md`: the UI stack constraint.
- Small behavior changes that come with the kit: pasting several lines into a single-line input joins them with spaces, a read-only input drops its undo history, and moving focus by keyboard scrolls the focused control into view.
