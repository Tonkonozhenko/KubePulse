# Tasks

## 1. Node cells in the store (design D2, D3)

- [x] 1.1 Move `Health`, `Issue`, and `Cause` to `crates/kubepulse-store/src/health.rs` and add the three node causes. Verify that `cargo test --workspace` passes with only import changes and borrowed matches.
- [x] 1.2 Add `node.rs` with `status` and `roles`, and `ColumnSpec::node_status` and `node_roles`. Verify with a unit test for each row of the D2 table, a cordoned node that is not ready, and roles that are sorted, single, and absent.
- [x] 1.3 Add `kube_quantity` and `Quantity` in `kubepulse-cluster`, `Cell::Quantity`, and `ColumnSpec::quantity`. Verify with tests: `16Gi`, `32617988Ki`, `64Gi` and `3920m`, `8`, `16` sort in that order, `32617988Ki` reads `31.1Gi` and `16777216Ki` reads `16Gi`, text that is not a quantity stays `Cell::Text`, and `size_of::<Cell>()` is unchanged. Run `cargo deny check licenses` and regenerate `assets/third-party-notices.txt`.

## 2. Contract and built-in view (design D1, D4)

- [x] 2.1 Add `ColumnSource::NodeStatus`, `NodeRoles`, and `Quantity`, set `CONTRACT_VERSION` to 1.5, and document them in `docs/extensions.md`. Verify with the `round_trip.rs` manifest, the doctests, and `tests/host.rs` updated to 1.5, with its earlier-contract test at 1.4.
- [x] 2.2 Map the sources in `columns_for`, and skip and log the node sources on other kinds. Verify with a `columns.rs` test for a Node and a Service.
- [x] 2.3 Add the Cluster group with the Nodes view and its catalog entries. Look up Config by id in `secret_columns_never_read_values`. Verify that the `kubepulse-builtin` tests and `builtin_kinds.rs` pass with the new category first and 22 kinds, with `builtin_kinds.rs` handling the sources without a path and the filtered Internal IP path.

## 3. Status in the interface (design D2)

- [x] 3.1 Rename the UI's `pod_health.rs` to `health.rs`, word the node causes in `locales/en.json`, and run `python3 scripts/check-i18n.py --write`. Verify with a `browsing.rs` test: a cordoned node under memory pressure reads `Ready, SchedulingDisabled` with `Tone::Danger` in the table and the panel, its tooltip lists both problems, and a healthy node has no tooltip.
- [x] 3.2 Draw quantity cells in their readable form, measured as drawn, with the exact value on hover, and name the exception in `AGENTS.md`. Verify with a `browsing.rs` test: `32617988Ki` shows as `31.1Gi`, its tooltip exists, and `dump_range` gives `32617988Ki`, while a CPU of `8` has no tooltip.

## 4. Cluster writes (design D5, D6, D7)

- [x] 4.1 Replace the default retry layer with one that skips evictions. Verify with a wiremock test: a 503 on a read is retried and succeeds, and a 429 on an eviction returns at once with its message.
- [x] 4.2 Add `set_unschedulable`, sharing the retry loop with `restart_object`. Verify in `object_writes.rs`: cordon retries a conflict on the newer node, uncordon removes the field, and a node already in the requested state gets no write.
- [x] 4.3 Add `plan` in `drain.rs`. Verify with unit tests for a managed pod, a DaemonSet pod, a static pod, a pod with no controller, a pod with `emptyDir`, a finished pod, and a pod being deleted, with each option off and on.
- [x] 4.4 Add `drain_node` and `DrainStream`. Verify with wiremock tests: a refusal sends no write, evictions carry the UID, a 429 shows as blocked and later succeeds, a 403 fails only its pod, a same-named replacement counts as gone, and dropping the stream or disconnecting stops further evictions.

## 5. Actions and dialog (design D8, D9)

- [x] 5.1 Add the services for cordon, uncordon, and drain to `ClusterServices`, `RuntimeServices`, the test fake, and `examples/soak.rs`. The drain counts as active work, with a translated label. Verify with `cargo build --workspace --all-targets`.
- [x] 5.2 Turn `kind_operation` into `kind_operations`, and add the row, menu, checked-row, and panel actions. Verify with `browsing.rs` tests: a schedulable node offers Cordon, a cordoned one offers Uncordon in the row, menu, and panel, checked nodes offer all three, and Pods offer none of them.
- [x] 5.3 Add Cordon and Uncordon to `ObjectDialog`, and reload the panel afterward. Verify with `browsing.rs` tests: nothing happens before the confirm click, a protected cluster asks for the node's name, and the open panel switches to Uncordon.
- [x] 5.4 Add Drain to `ObjectDialog`, with its explanation, checkboxes, progress, and blocked pods. Verify with `browsing.rs` tests: two nodes drain one after the other, a refusal is retried with the checked option, a blocked pod shows its reason, and cancelling drops the stream and reloads the panel.
- [x] 5.5 Add cordon, uncordon, and drain to the cluster change exceptions in `AGENTS.md`. Verify that the rule lists the same operations as `Operation`, apart from edits.

## 6. Integration checks

- [x] 6.1 Extend `real_cluster.rs`: the Cluster category is present, the node reads `Ready` with a role and capacity, cordon and uncordon round-trip, and a drain without options is refused, naming a pod with no controller and leaving the node schedulable. Uncordon the node on cleanup. Verify by running it on the `kubepulse-e2e` profile.
- [x] 6.2 Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`, `python3 scripts/check-crate-graph.py`, and `python3 scripts/check-i18n.py`. All must pass.
- [ ] 6.3 Run the app against `kubepulse-e2e` only, with a second node added by `minikube node add -p kubepulse-e2e`. Drain the second node while it runs a two-replica Deployment whose disruption budget allows no evictions. Confirm that the blocked pod and its reason show, that relaxing the budget lets the drain finish, that cancelling another drain leaves the node cordoned, and that disconnecting during a drain warns first.
- [x] 6.4 Run `openspec validate add-nodes-view --strict`, which must pass.

## Workflow follow-up

- Archive the change with `/opsx:archive` after review.
