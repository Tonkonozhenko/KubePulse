# general/nodes Specification

## Purpose

Lets users see at a glance which nodes a cluster has, whether each one is healthy and accepting pods, and how large it is.

## Requirements

### Requirement: Nodes table
The system SHALL offer a Nodes view whose table shows each node's name, status, roles, kubelet version, internal IP, CPU, memory, and pod capacity, and creation time.

#### Scenario: Open Nodes
- **WHEN** the user opens Nodes on a connected cluster
- **THEN** the table lists every node with those columns, and no namespace control appears

#### Scenario: Node without an internal IP
- **WHEN** a node reports no internal IP
- **THEN** its Internal IP cell is empty, and the rest of the row shows normally

### Requirement: Node status
A node's status SHALL read `Ready` when its Ready condition is True, `NotReady` when that condition has any other value, and `Unknown` when the node does not report it. A cordoned node's status SHALL also read `SchedulingDisabled`. The table and the detail panel MUST show the same status and color.

#### Scenario: Healthy node
- **WHEN** a node's Ready condition is True and it has no problems
- **THEN** its status reads `Ready` in the success color, with no tooltip

#### Scenario: Node stops reporting
- **WHEN** a node's Ready condition becomes Unknown
- **THEN** its status reads `NotReady` in the danger color

#### Scenario: Cordoned node
- **WHEN** a healthy node is cordoned
- **THEN** its status reads `Ready, SchedulingDisabled` in the warning color

#### Scenario: New node
- **WHEN** a node has not reported a Ready condition yet
- **THEN** its status reads `Unknown` in the warning color

### Requirement: Node problems set the color
A node's status color SHALL be the worst of its problems. Not being ready, resource pressure, and an unavailable network SHALL be dangers. Being cordoned SHALL be a warning.

#### Scenario: Ready node under disk pressure
- **WHEN** a node's Ready and DiskPressure conditions are both True
- **THEN** its status reads `Ready` in the danger color

#### Scenario: Cordoned and not ready
- **WHEN** a cordoned node is not ready
- **THEN** its status reads `NotReady, SchedulingDisabled` in the danger color

### Requirement: Node problems are explained on hover
Hovering over the status of a node with problems, in the table or the detail panel, SHALL list each problem with the cluster's message exactly as received, if it gave one.

#### Scenario: Several problems
- **WHEN** the user hovers over the status of a cordoned node under memory pressure
- **THEN** the tooltip names MemoryPressure with the cluster's message, and says that the node is cordoned

### Requirement: Node roles
The Roles column SHALL list the roles given by the node's role labels, in alphabetical order, and SHALL be empty for a node with none.

#### Scenario: Two roles
- **WHEN** a node is labeled with the roles `worker` and `control-plane`
- **THEN** its Roles cell shows `control-plane, worker`

### Requirement: Node capacity sorts by amount
The CPU, Memory, and Pods columns SHALL show the node's capacity and SHALL sort by the amount it stands for, whatever unit it is written in.

#### Scenario: Different units
- **WHEN** the user sorts by Memory ascending and three nodes have `32617988Ki`, `16Gi`, and `64Gi`
- **THEN** the order is `16Gi`, `32617988Ki`, `64Gi`

#### Scenario: CPU counts
- **WHEN** the user sorts by CPU ascending and three nodes have `16`, `8`, and `3920m`
- **THEN** the order is `3920m`, `8`, `16`

### Requirement: Memory is readable
The Memory column SHALL show an amount written in a binary unit in the largest binary unit that keeps it at 1 or more, with at most one decimal. The exact value as received SHALL show on hover and in a copied cell. CPU and pod counts SHALL show as received.

#### Scenario: Memory in Ki
- **WHEN** a node reports `32617988Ki` of memory
- **THEN** its Memory cell shows `31.1Gi`, and hovering over it or copying it gives `32617988Ki`

#### Scenario: Whole amount
- **WHEN** a node reports `16777216Ki` of memory
- **THEN** its Memory cell shows `16Gi`

#### Scenario: Filter by either form
- **WHEN** the user filters by `31.1Gi` or by `32617988Ki`
- **THEN** the node is shown
