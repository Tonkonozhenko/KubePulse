# Tasks

All tasks land in one commit, because the workspace does not build between them.

## 1. Dependency

- [x] 1.1 Set `gpui-kit = "=1.2.0"` in `Cargo.toml`, update its comment, and run `cargo update -p gpui-kit`. Verify with `cargo tree -p kubepulse-ui -i gpui` that `gpui` 0.3.0 is used, and that the only `gpui-pre*` crate `cargo tree` lists is `gpui-pre-macros` with its own dependencies.
- [x] 1.2 Allow `BSL-1.0` in `deny.toml`, then run `cargo deny check licenses`, which must pass with no other change to that file. If another license is rejected, stop and report it.

## 2. Code changes (design D2, D3)

- [x] 2.1 Remove the `IntoElement` impls for `LineText` and `SelectionArea` in `log_selection.rs`. Verify that `cargo build -p kubepulse-ui` reports no conflicting impls.
- [x] 2.2 Await the window in `app.rs`, logging a failure and quitting. Verify that `cargo build --workspace` passes and that the `startup_check` example reports its first frame.
- [x] 2.3 Update window opening in `tests/` (`browsing`, `language`, `logs`, `manifest`, `shell`, `terminal`, `theme`) and in `examples/soak.rs`. Fix anything else the compiler reports. Verify that `cargo test --workspace` passes without weakening an assertion.

## 3. Project rule and notices (design D4)

- [x] 3.1 Rewrite the UI stack constraint in `AGENTS.md` as in D4. Verify by reading the updated line.
- [x] 3.2 Regenerate the notices with `cargo about generate --locked --fail -o assets/third-party-notices.txt about.hbs`. Verify that they list `gpui 0.3.0`.

## 4. Integration checks

- [x] 4.1 Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `python3 scripts/check-crate-graph.py`, and `python3 scripts/check-i18n.py`. All must pass.
- [x] 4.2 Run the ignored `browsing` scale tests in release mode, as CI does. They must stay within their limits.
- [ ] 4.3 Run the app against the `kubepulse-e2e` profile only, on Wayland and on X11. Check table scrolling, column resizing, dialogs, log selection and copying, the terminal, the manifest editor, tab dragging, and theme switching.
- [x] 4.4 Run `openspec validate adopt-official-gpui --strict`, which must pass.

## Workflow follow-up

- Confirm that CI passes on macOS and Windows after the push.
- Archive the change with `/opsx:archive` after review.
