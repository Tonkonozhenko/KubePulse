# Design

## Context

See `proposal.md` for the motivation and the specs for required behavior. What shapes the approach:

- `kubepulse-builtin` may use only the extension contract, now at 1.4. Pod columns that need the whole object already have their own sources (`PodContainers`, `PodRestarts`), which `columns_for` skips on other kinds.
- The store evaluates a `ColumnSpec` once per change into a compact `Cell`. `Cell::Flagged` holds a status text and its `Issue`s, and `status_cell_tone` colors it by the worst of both. The detail panel evaluates the same spec on the object it loads.
- `ObjectDialog` confirms Delete, Restart, and Run. It runs up to 8 requests at once, keeps failed objects for a retry, and learns that it was cancelled only after a request finishes.
- `restart_object` reads, edits, and replaces, retrying a conflict up to 3 times.
- `SessionHandle::spawn_stream` runs long work in the session's task tree, and `track_work` makes it count in the warning before disconnecting. Dropping a stream, such as `LogStream`, stops its work.
- The Kubernetes client retries HTTP 429 by itself, up to 15 times with growing delays. That is also the answer to an eviction that a disruption budget refuses, so today such a refusal would stay hidden for minutes.

## Goals / Non-Goals

**Goals:**

- One evaluation of node status for the table, the panel, and the choice between Cordon and Uncordon.
- A drain that cannot outlive its dialog or its session.

**Non-Goals:**

- Draining in the background after the dialog closes.
- A preview of the pods a drain would evict.
- Overriding a pod's grace period, a drain timeout, or bypassing disruption budgets.
- Problems reported by custom node conditions. The panel's Conditions section still shows them.
- Changing the PersistentVolumes Capacity column.

## Decisions

### D1: Three column sources, contract 1.5

`ColumnSource` gains `NodeStatus` and `NodeRoles`, without fields and only for nodes, and `Quantity { path }`, for any kind.

A path cannot express the first two. `NotReady` appears nowhere in the object, and roles are the suffixes of label keys (`node-role.kubernetes.io/<role>`).

*Alternative:* reuse `Status { paths }` and special-case Node in the host, as Pod does. Rejected: a pod's paths give its real text and the host only adds problems, while a node's paths would be ignored.

### D2: Node health in the store

`Health`, `Issue`, and `Cause` move from `pod.rs` to a new `health.rs`. `Cause` gains `NodeNotReady`, `NodeCondition(Symbol)`, and `Cordoned`, and stops being `Copy`. A new `node.rs` has `status(&Value) -> Cell` and `roles(&Value) -> Cell`:

| Observed | Text | Issue |
|---|---|---|
| Ready is True | `Ready` | none |
| Ready has another value | `NotReady` | `NodeNotReady`, Failing, with its message |
| No Ready condition | `Unknown` | none, because the text is already a warning |
| A `*Pressure` condition or `NetworkUnavailable` is True | unchanged | `NodeCondition`, Failing, with its message |
| `spec.unschedulable` is true | adds `, SchedulingDisabled` | `Cordoned`, Attention |

Pressure is Failing so that the status matches the danger color its condition already has in the panel. A node without issues is a plain `Cell::Text`, as for pods. The status words are not translated, like every other status.

`pod_health.rs` becomes `health.rs` in the UI and words the new causes.

### D3: Quantity cells use `kube_quantity`

`Cell::Quantity(Box<Quantity>)` keeps the received text and the parsed amount. It copies as its text, compares by amount, and filters on both its text and its readable form. Text that does not parse becomes `Cell::Text`.

`kube_quantity` 0.9 is Apache-2.0 and accepts any `k8s-openapi` 0.x, so it fits the version in use.

`Quantity` lives in `kubepulse-cluster`, because the crate graph allows Kubernetes libraries nowhere else. Its `readable()` gives the shown form. Only text ending in a binary suffix (`Ki` to `Ei`) is converted, so CPU and pod counts need no separate column source. The table draws and measures that form, and adds a tooltip when it differs from the text. This is a second exception to showing data as received, next to timestamps, and `AGENTS.md` names it.

*Alternative:* plain path columns. Rejected: `16` would sort before `8`.

### D4: The Cluster group comes first

Nodes is the only view in a new `builtin.cluster` extension, placed first in `GROUPS`, using the existing `ViewIcon::Server`. Namespaces and events can join it later.

### D5: Cordon follows the restart pattern

`SessionHandle::set_unschedulable(target, bool)` shares the read, edit, replace, and retry loop with `restart_object`. The edit returns whether it changed anything, and an unchanged node is not written. Uncordon removes `spec.unschedulable` rather than setting it to false.

Cordon, uncordon, and drain skip the dry run and diff, like Restart: the user authors no content, and the confirmation names the targets. `AGENTS.md` is updated to list them.

### D6: Drain is a stream in the session's tree

A new `drain.rs` in `kubepulse-cluster` has `SessionHandle::drain_node(target, DrainOptions, label) -> DrainStream`, built like `open_exec`. `DrainOptions` has `unmanaged` and `local_data`, both false. The stream is a `watch` of `DrainStatus`: pods gone, total, blocked pods with reasons, and the final result. If the channel closes without a result, the session ended.

Steps:

1. List the node's pods with the field selector `spec.nodeName`, and pass them to a pure function `plan(pods, options)`. A refusal ends here, before anything changes.
2. Cordon the node (D5).
3. List and plan again, because pods can arrive before the cordon. A refusal here leaves the node cordoned, and its message says so.
4. Remember the planned pods by UID. Every 2 seconds, request eviction for those not yet accepted, list again, and publish progress. Finish when no planned UID is left except those whose eviction failed.

`plan` skips static pods (annotation `kubernetes.io/config.mirror`) and pods controlled by a DaemonSet. It refuses unfinished pods with no controller, and unfinished pods with an `emptyDir` volume, unless allowed. Pods already being deleted are waited for but not evicted.

Each eviction carries the pod's UID as a precondition, so a replacement with the same name is safe. The replies mean:

| Reply | Meaning |
|---|---|
| Success | Accepted. Wait for the pod to go. |
| 404, 409 | The pod is gone or replaced. |
| 429 | Blocked. Show the message and try again on the next tick. |
| Anything else | That pod failed. Continue with the others and fail at the end. |

*Alternative:* a watch on the node's pods. Rejected: refused evictions need a timer anyway, so one loop does both.

### D7: The client must not retry evictions

The session builds its client with `default_retry` off and adds its own retry layer. The layer delegates to the same `RetryPolicy::server_retry()`, except that it never retries a request whose path ends in `/eviction`. Every other request behaves as before.

*Alternatives:* a second client for drains would run credential helpers again. A timeout around each eviction would lose the budget's message.

### D8: The dialog drives drains one at a time

`Operation` gains `Cordon`, `Uncordon`, and `Drain`. The first two use the existing path. For Drain, the dialog:

- Shows what draining does, that cancelling leaves the node cordoned, and two checkboxes for `DrainOptions`.
- Runs one node after another in a gpui `Task` that it owns, which holds the current `DrainStream`. Cancelling drops the task, so the stream's guard stops the work at once.
- Shows the current node, pods gone out of the total, and blocked pods with their reasons.

Refusals and failures become the item's error, so changing a checkbox and confirming again is the existing retry.

`on_done` is also called when a drain fails or is cancelled, possibly with no objects, because the node may be cordoned by then. For the three node operations, `ClusterTab` then reloads the detail panel if it shows a node.

*Alternative:* run drains in the background with an entry in the status bar. It would free the window, but needs its own place for progress, errors, and retry.

### D9: One slot for Cordon and Uncordon

`kind_operation` becomes `kind_operations` and returns a slice. `row_actions` for Node is Cordon, Drain, Edit, Delete. When a row is drawn or its menu is built, Cordon becomes Uncordon if the row's status cell has the `Cordoned` cause. The panel asks its own status cell. The column width stays fixed, because the number of buttons does not change.

With checked rows, all three buttons show, because the checked nodes can differ. Icons: `Ban` for Cordon, `CircleCheck` for Uncordon, `LogOut` for Drain.

## Risks / Trade-offs

- **A drain blocks the window** → Draining can take many minutes, and the dialog is modal. Progress and blocked pods stay visible, and cancelling is immediate and safe to resume by draining again.
- **Draining removes the last place a pod can run** → The confirmation says pods will be evicted. Budgets protect workloads that define them, and nothing else can be known in advance.
- **An eviction in flight at cancellation can still take effect** → The request may have reached the cluster. The dialog promises only that no further evictions start.
- **Retry layer regression** → The change touches every request. A test covers that a 503 on a normal request is still retried and a 429 on an eviction is not.
- **Readable memory is rounded** → The exact value is one hover or copy away, and sorting uses the exact amount.
- **Working tree has uncommitted changes** → They touch the same UI files and the main `resource-browsing` spec, and the delta is based on them. Commit them before applying this change.
