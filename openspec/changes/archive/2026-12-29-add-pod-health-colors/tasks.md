# Tasks

## 1. Pod health in the store (design D1, D3)

- [x] 1.1 Add `crates/kubepulse-store/src/pod.rs` with `Health`, `containers`, and `issues`. Verify with unit tests for each row of the D1 table and each numbered issue rule, including a sidecar, a pod being deleted, and a `Succeeded` pod.
- [x] 1.2 Turn `ColumnSpec` into the four sources in D3, and add the `Flagged`, `Containers`, and `Restarts` cells with their text and comparison. Verify with `row.rs` tests: a healthy pod's status stays `Cell::Text`, restarts sum regular and sidecar containers but not ordinary init containers, and `size_of::<Cell>()` is unchanged.
- [x] 1.3 Use the new text and comparison in `query.rs`. Verify with tests: sorting containers descending gives failing, attention, healthy; `Restarts` and `Number` sort together numerically; and filtering matches a container reason but not a container name.
- [x] 1.4 Give synthetic pods statuses for both containers, and switch `synthetic::pod_columns` to the new sources. Verify that `cargo test -p kubepulse-store --test memory` stays within 800 bytes per pod, and that the ignored `scale` tests pass in release mode.

## 2. Contract and built-in columns (design D2)

- [x] 2.1 Add `ColumnSource::PodContainers` and `PodRestarts`, set `CONTRACT_VERSION` to 1.4, and document both in `docs/extensions.md`. Verify with the `round_trip.rs` manifest, the doctests, and the host test for an earlier contract, moved to 1.3.
- [x] 2.2 Map the sources in `columns_for`, use the pod-aware status spec on Pod, and skip and log the pod sources on other kinds. Verify with a `columns.rs` test for a Pod and a Service.
- [x] 2.3 Declare the built-in Pod columns Status, Containers, Restarts, Node, and IP, and add `Containers` to the built-in catalogs. Verify that the `kubepulse-builtin` tests and `builtin_kinds.rs` pass, updating the latter for sources without a path.

## 3. Table cells (design D4)

- [x] 3.1 Color a pod's status by the worse of its text and issues, with a tooltip listing the issues. Add the message keys and run `python3 scripts/check-i18n.py --write`. Verify with a `browsing.rs` test: a running pod with an unready container reads `Running` with `Tone::Warning`, one with a non-zero exit has `Tone::Danger`, and a healthy pod has no tooltip.
- [x] 3.2 Draw the Containers cell with its tooltip, and add `ColumnRole::Containers` with its own measurement. Verify with `browsing.rs` tests: the copied text is `1/2`, the squares have the expected tones, 13 containers show `+3`, and a fitted column holds five squares.
- [x] 3.3 Draw the Restarts cell with its recent age and tooltip. Verify with a `browsing.rs` test: a restart 5 minutes ago shows `3 (5m)` in the warning tone, one from two days ago shows the plain total, and `dump_range` gives `3` for both.

## 4. Actions on the right (design D5)

- [x] 4.1 Move the actions column to the end, pinned right, with zero padding and the exact button width. Update `column_roles`, the leading column count, and the fit ranges. Verify by updating the column indexes in `browsing.rs` and `language.rs`, and by changing `the_actions_column_ends_just_after_its_last_button` to require that the column's edges match the first and last buttons within 1 px.
- [x] 4.2 Hide the table's vertical scrollbar and draw one in a gutter beside it. Verify with a `browsing.rs` test: with more rows than fit, the scrollbar's bounds do not overlap a row's Delete button, and dragging or scrolling still moves the rows.

## 5. Detail panel (design D4, D6)

- [x] 5.1 Color the header status from the evaluated cell and add its issue tooltip. Verify by extending `a_crash_looping_pod_reads_the_same_in_the_table_and_the_panel` with a pod whose probe is not passing.
- [x] 5.2 Add the Containers section. Verify with a `browsing.rs` test: a pod with an init container and an app container last ended by `OOMKilled` lists both, with the init mark, restart count, and exit code 137, and a Deployment has no section.

## 6. Integration checks

- [x] 6.1 Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`, `python3 scripts/check-crate-graph.py`, and `python3 scripts/check-i18n.py`. All must pass.
- [x] 6.2 Run the ignored `browsing` scale tests in release mode, as CI does. They must pass with the new cells.
- [ ] 6.3 Run the app against the `kubepulse-e2e` profile only (`KUBECONFIG=$PWD/target/e2e.kubeconfig cargo run`), with one healthy pod, one with a readiness probe that never passes, one crash-looping, one with an image that cannot be pulled, and one completed. Confirm the colors and tooltips in a light and a dark theme, and that the actions stay at the right edge while scrolling sideways.
- [x] 6.4 Run `openspec validate add-pod-health-colors --strict`, which must pass.

## Workflow follow-up

- Archive the change with `/opsx:archive` after review.
