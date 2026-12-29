# Design

## Context

See proposal.md for why. What shapes the approach:

- A column is a `ColumnSpec` holding JSON paths. The store evaluates it once per change into a compact `Cell` (`Empty`, `Number`, `Text`). The watch keeps the full object without `managedFields` until then, so probes and container statuses are available at projection.
- The detail panel evaluates the same status column on the full object (`status_text` in `detail.rs`), which is why the two always agree.
- `kubepulse-builtin` may use only the extension contract, now at version 1.3.
- Rows take 659 bytes per pod in `kubepulse-store/tests/memory.rs`, with a limit of 800.
- Tables with a timestamp column already redraw every second.
- The table component supports right-pinned columns. Its vertical scrollbar is an overlay on the table's right edge.

## Goals / Non-Goals

**Goals:**
- One classification of pod health, shared by the table and the detail panel.
- No code per row in extensions, and no new requests to the cluster.

**Non-Goals:**
- Reading probe failure events in the table. A liveness failure is not recorded in pod status, so it shows only through its effect: the restart.
- Health colors for workloads such as Deployments.
- A filter that shows only pods with problems.
- Live updates in the detail panel, which loads its object once.

## Decisions

### D1: Classification lives in `kubepulse-store/src/pod.rs`

Two functions read a pod's JSON:

- `containers(&Value) -> Vec<Container>`: name, kind (`Regular`, `Sidecar`, `Init`, `Ephemeral`), state, readiness, restart count, last termination. A sidecar is an init container with `restartPolicy: Always`.
- `issues(&Value) -> Vec<Issue>`: a severity, a cause, the container if any, and the cluster's reason or message.

Both use `Health { Neutral, Good, Attention, Failing }`, ordered by severity. The UI maps it to `Tone`. The store holds causes as an enum, never text, because translation belongs to the UI.

| Container state | Health |
|---|---|
| Running and ready | Good |
| Running, not ready | Attention |
| Waiting: `ContainerCreating`, `PodInitializing` | Attention |
| Waiting: any other reason | Failing |
| Terminated, exit code 0 | Neutral |
| Terminated, any other exit code | Failing |
| No status reported | Neutral |

Issues, in this order:

1. `deletionTimestamp` is set: one `Deleting` issue (Attention), and nothing else is checked, because containers losing readiness is expected then.
2. Phase `Succeeded`: no issues.
3. Each failing container, including init containers but not ephemeral ones, whose debugging sessions say nothing about the pod: Failing, with its reason and exit code.
4. A running container with `started: false` and a `startupProbe`: startup probe not passed. Otherwise, a running container that is not ready and has a `readinessProbe`: readiness probe not passing. Both are Attention.
5. Condition `Ready` is False with reason `ReadinessGatesNotReady`: Attention, with its message.
6. Condition `PodScheduled` is False: Attention, with its message.

*Alternative:* classify in the UI on render. Rejected: rows do not keep the object, and the panel would need a second implementation.

### D2: Two new column sources, contract 1.4

`ColumnSource` gains `PodContainers` and `PodRestarts`, both without fields. `columns_for` skips and logs them on any kind but Pod. Built-in Pod columns become Status, Containers, Restarts, Node, IP.

Status needs no contract change. `ColumnSource::Status` already lets the host pick the color, so `columns_for` builds a pod-aware spec for any status column on Pod.

*Alternatives:* a general expression language for columns is far more than two columns need. `Computed` columns cannot be sorted or filtered, and arrive late.

### D3: Cells

`ColumnSpec` holds an enum: paths, pod status paths, pod containers, or pod restarts. `Cell` gains:

- `Flagged(ArcIntern<Flagged>)`: status text plus issues. A pod without issues still gives `Text`, so healthy rows cost nothing extra.
- `Containers(ArcIntern<Containers>)`: each counted container's name, health, state, and reason. It leaves out restart counts and times, so replicas of one workload share a value.
- `Restarts(Box<Restarts>)`: total, last termination time, reason. A pod that never restarted gives `Number(0)`.

Every variant is at most as large as `Text`, so `Cell` does not grow.

`Cell` gets one text method and one comparison, which replace the matches in `query.rs` and `cell_text`. `Flagged` compares and filters as its text, and `Restarts` as its number, mixed freely with the plain variants. `Containers` has the text `1/2`, which only copying shows, compares by worst health and then by the number of affected containers, and filters on its reasons. It does not filter on container names, because a shared sidecar's name would match every pod.

### D4: Drawing

- **Status**: `cell_tone` returns the worse of the text's tone and the issues' severity. Neutral and success rank lowest. The tooltip has one line per issue. `DetailView` keeps the evaluated cell instead of a string and draws its header tag through the same function.
- **Containers**: 8 px rounded squares with 2 px gaps, colored from the theme. Past ten, a `+N` in the color of the worst hidden container. The column gets its own `ColumnRole::Containers` (110 / 60 / 240), and `content_width` measures the squares of the widest cell.
- **Restarts**: the total. If the last termination is under an hour old, the text is `3 (5m)`, using `age()`, in the theme's warning color. The one-second redraw makes it expire. `cell_text` stays the plain total, so copying gives `3`.

Probe and state wording comes from `locales/en.json`. Reasons and messages are shown as received.

### D5: Actions column on the right, exactly as wide as its buttons

The column moves to the end of `table_columns` with `fixed_right()` and zero padding, and `actions_width` drops its padding term. `ACTIONS_COLUMN` stops being a constant, because the index depends on the kind. The leading columns are now the checkbox, name, and namespace. Fitting computed columns uses the range before the last column.

The overlay scrollbar would cover part of the last button, Delete. The table therefore hides its own vertical scrollbar, and the browser draws one in a gutter beside the table, bound to the table's scroll handle. The detail panel already does this.

*Alternative:* padding inside the column to clear the scrollbar. Rejected: the column must be exactly as wide as its buttons.

### D6: Detail panel section

`render_containers` follows the summary. Each container is a row with its name, a kind tag unless regular, a state tag, readiness, and restarts. A muted line gives the last termination's reason, exit code, and exact time.

## Risks / Trade-offs

- **Memory per pod** → Containers and issues are interned, and restarts are boxed only when there are any. The synthetic pods get realistic container statuses, and the 800-byte limit in `memory.rs` must still pass.
- **Yellow flashes during rollouts** → A starting pod is briefly not ready and shows the warning color. That is accurate, and matches the existing color for `ContainerCreating`.
- **"Not passing" covers two cases** → Pod status does not say whether a readiness probe is failing or has not succeeded yet. The wording claims neither.
- **Clock skew** → A termination time in the future gives no age, so the restart is not marked recent.
- **Muscle memory** → Row actions move from left to right in every table. This was requested.
- **Overlap with `adopt-official-gpui`** → Both touch `tests/browsing.rs`. Apply that change first, so the new UI is written once against the final toolkit version.
