# Proposal

## Why

Nodes are listed only under Other resources, with a name and a creation time. Users cannot see which nodes are unhealthy or cordoned, what they run, or how big they are, and they have to leave the application to take a node out of service.

## What Changes

- A **Cluster** group appears first in the sidebar, with a **Nodes** view.
- The Nodes table shows Status, Roles, Version, Internal IP, CPU, Memory, Pods, and Created. CPU, Memory, and Pods are the node's capacity, sorted by amount. Memory shows in a readable unit, such as `31.1Gi` for `32617988Ki`, with the exact value on hover and when copied.
- A node's **Status** reads `Ready`, `NotReady`, or `Unknown`, followed by `SchedulingDisabled` when it is cordoned. Its color reflects the node's worst problem, including resource pressure, and hovering lists the problems.
- Nodes gain **Cordon**, **Uncordon**, and **Drain** in the row actions, the right-click menu, the detail panel, and for checked rows. Each asks for confirmation first.
- Drain cordons the node, then evicts its pods through the cluster's eviction API, so disruption budgets are respected. It shows progress and which pods are blocked, and it can be cancelled.
- Drain refuses to start when it would lose pods that nothing recreates, or temporary pod data, unless the user allows it.
- The extension contract gains column sources for node status, node roles, and quantities. Its version becomes 1.5.

Out of scope: listing a node's pods in its detail panel, live CPU and memory usage, editing taints or labels outside the manifest editor, and opening a shell on a node.

## Capabilities

### New Capabilities
- `general/nodes`: What the Nodes table and detail panel show about a node: status, problems, roles, and capacity.
- `general/node-maintenance`: Taking nodes out of service and back: cordon, uncordon, and drain.

### Modified Capabilities
- `general/resource-browsing`: The navigation covers cluster kinds, and node rows offer their own actions.
- `general/cluster-sessions`: Disconnecting also stops drains, after a warning.
- `shell/kind-navigation`: The built-in groups start with Cluster.
- `arch/extension-system`: Adds column sources for node status, node roles, and quantities.

## Impact

- `crates/kubepulse-extension-api`: three `ColumnSource` variants and contract version 1.5, documented in `docs/extensions.md`.
- `crates/kubepulse-builtin`: the Cluster group and its translations.
- `crates/kubepulse-store`: node health, roles, and a quantity cell.
- `crates/kubepulse-cluster`: cordon and uncordon writes, a new drain module, and a client retry policy that leaves evictions alone.
- `crates/kubepulse-ui`: row actions, the confirmation dialog, the detail panel, services, and message catalogs.
- `AGENTS.md`: cordon, uncordon, and drain join the changes that need a confirmation but no dry run or diff. Readable memory joins timestamps as an exception to showing data as received.
- New dependency: `kube_quantity` (Apache-2.0), for comparing quantities.
