# Proposal

## Why

The pod list hides most problems. A pod whose readiness probe fails still shows a green `Running` tag, nothing shows how many containers are ready or which one is broken, and Restarts counts only the first container. Finding an unhealthy pod means opening pods one by one.

## What Changes

- A **Containers** column shows the ready count and one square per container, such as `1/2 ■■`, colored by each container's state. Hovering lists every container's name, state, and reason.
- A pod's **Status** keeps its text as received but takes the color of the pod's worst problem: a running pod whose readiness or startup probe has not passed turns warning colored, and one with a failing container turns danger colored. Hovering lists the problems.
- **Restarts** becomes the total over the pod's containers. When the last restart was within an hour, the cell shows how long ago and turns warning colored, such as `3 (5m)`.
- The detail panel gets a **Containers** section with each container's state, readiness, restarts, and last termination.
- The row actions column moves to the **right edge** of every table and becomes exactly as wide as its buttons and the gaps between them, with no padding.
- The extension contract gains two column sources, for container state and restarts, so the built-in pod columns need no private access. The contract version becomes 1.4.

## Capabilities

### New Capabilities
<!-- None -->

### Modified Capabilities
- `general/resource-browsing`: Adds container state, pod problems, restart totals, and the detail panel's containers section. The status color requirement now allows for pod problems, and the row actions column is pinned to the right.
- `general/table-columns`: The actions column has no padding, and the Containers column is measured as drawn.
- `arch/extension-system`: Adds column sources for a pod's containers and restarts.

## Impact

- `crates/kubepulse-extension-api`: two `ColumnSource` variants and contract version 1.4. `docs/extensions.md` documents them.
- `crates/kubepulse-store`: a new pod health module, new `Cell` variants, and sorting and filtering for them. The memory limit per pod still applies.
- `crates/kubepulse-builtin`: the Pod view's columns and its `Containers` title.
- `crates/kubepulse-ui`: `columns.rs`, `resource_browser.rs`, `status.rs`, `detail.rs`, and the message catalogs.
- No new dependencies, and no additional requests to the cluster.
