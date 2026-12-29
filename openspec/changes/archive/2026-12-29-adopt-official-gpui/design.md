# Design

## Context

See proposal.md for why. The state on 2026-12-29, from the crate registry and the kit's release notes:

| Crate | Now | Latest | Notes |
|---|---|---|---|
| `gpui-kit` | 0.9.1 | 1.2.0 | 0.9.1 to 0.13.0 pin `gpui-pre`. 1.0.0 and later pin `gpui =0.3.0`. |
| `gpui` | not used | 0.3.0 | Published by Zed from its own repository. Apache-2.0. |
| `gpui-pre` | 0.3.12 | 0.3.16 | Third-party snapshots of the same code. |

`kubepulse-ui` never names a GPUI crate. Everything goes through `gpui_kit::*`, so the backend change needs no import changes.

This plan was made from release notes and a search of the code. Nothing has been compiled against 1.2.0 yet.

## Goals / Non-Goals

**Goals:**
- Run on official `gpui`, with the app behaving as it does today.

**Non-Goals:**
- Depending on `gpui` directly, or replacing the kit.
- Enabling the kit's optional `gpui-fast` backend, which is a third-party fork.
- Adopting new kit features.

## Decisions

### D1: Change the backend through the kit

Pin `gpui-kit = "=1.2.0"` and let it select `gpui` 0.3.0. The kit provides the table, editor, dock, and dialogs, and it pins one exact GPUI version. A separate direct dependency could only drift from it.

The pin stays exact, because the kit says GPUI upgrades, which can break the re-exported API, arrive in its minor releases.

*Alternatives:* using `gpui` without the kit would mean writing those components by hand. Kit 1.0.0 also uses official GPUI, but offers nothing over 1.2.0, which breaks no API since.

### D2: One step from 0.9.1 to 1.2.0

The breaking changes that reach this code:

| Since | Change | Where |
|---|---|---|
| 0.11 | Every `Element` gets `IntoElement` automatically | Remove two impls in `log_selection.rs` |
| 0.13 | `open_window` returns a `Task`, and its builder must be `'static` | `app.rs`, `examples/soak.rs`, seven test files |
| 0.13 | `open_dialog` returns an id | The six calls already end in `;`, so probably nothing |

Calendar types, custom grammars, `Colorize::mix`, sheets, and popup menu variants also changed, but the code does not use them. The compiler finds anything missed.

*Alternative:* stop at each minor version. Rejected: the intermediate versions use snapshots this change removes.

### D3: Opening the window

In `app.rs`, a spawned task awaits the window. If opening fails, it logs the error and quits, because an app without a window would otherwise keep running unseen. Dropping the task would cancel the window, so it must be awaited or detached.

Tests resolve the task on the test executor. Each test file has its own copy of the window setup, and each gets the same small edit.

### D4: The project rule

The UI stack rule in `AGENTS.md` becomes: use `gpui-kit` on an exact pin, which brings the official `gpui`. Upgrade the kit in one commit of its own. Do not add `gpui` directly, and do not substitute `gpui-pre`, `gpui-ce`, or the `gpui-fast` feature. The comment in `Cargo.toml` changes to match.

### D5: Keeping today's behavior

Two kit changes would alter the app, so the code adapts:

- A dialog now focuses its first button, so Enter would press Cancel in the object confirmation. The confirmation focuses its own text on opening instead, and Enter still does nothing.
- Drag auto-scroll now starts only at an edge that hides part of the registered bounds. The log selection registers the bounds of its whole content rather than the viewport.

Table cells also have new element ids, which only the tests use.

## Risks / Trade-offs

- **`gpui` 0.3.0 and kit 1.x are weeks old** → The suite covers the UI through real windows, and the app is checked by hand. CI builds all three platforms.
- **Rendering or input regressions on one platform** → The change is a single commit, so reverting it restores 0.9.1.
- **New licenses in the dependency tree** → The kit requires `notify` 9, which always pulls in `xxhash-rust` under BSL-1.0. That license is permissive and not in the GPL family, so `deny.toml` allows it. `cargo deny check licenses` must pass before anything else is done.
- **Table internals changed over several releases** → Column fitting and pinned columns depend on them, and `tests/browsing.rs` covers both.
- **Upstream may slow down between releases** → The kit absorbs that, and the exact pin keeps builds stable.
- **`gpui` 0.3.0 can crash while exiting with an NVIDIA driver** → Its atlas reclaim thread can outlive the renderer and destroy the GPU device during process exit (zed-industries/gpui#1155, open on 2026-12-29, not fixed on `main`). Accepted until a fixed release: the crash comes after the app has shut down. `startup_check` quits right after its first frame, so it reports the frame and then crashes on an affected machine.
