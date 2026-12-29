# general/node-maintenance Specification

## Purpose

Lets users take nodes out of service and return them, by cordoning, uncordoning, and draining, without losing work by surprise.

## Requirements

### Requirement: Node actions
The system SHALL offer Drain, and either Cordon or Uncordon depending on the node's current state, on every node in the row actions column, the row's right-click menu, and the detail panel. Other kinds MUST NOT offer them.

#### Scenario: Schedulable node
- **WHEN** the user views a node that accepts pods
- **THEN** it offers Cordon and Drain, and not Uncordon

#### Scenario: Cordoned node
- **WHEN** the user views a cordoned node
- **THEN** it offers Uncordon and Drain, and not Cordon

#### Scenario: State changes while the panel is open
- **WHEN** the user cordons the node open in the detail panel
- **THEN** the panel shows the new status and offers Uncordon

### Requirement: Cordon and uncordon change only scheduling
Cordoning SHALL mark the node unschedulable, and uncordoning SHALL remove that mark. Neither SHALL change anything else or affect running pods. The write MUST carry the `resourceVersion` the system read, and after a conflict the system SHALL read the node again and retry.

#### Scenario: Cordon a node
- **WHEN** the user confirms cordoning a node
- **THEN** the node accepts no new pods, and its running pods keep running

#### Scenario: Node changes in between
- **WHEN** another actor updates the node between the read and the write
- **THEN** the other actor's change is kept, and the node is cordoned

#### Scenario: Already in the requested state
- **WHEN** the user cordons several checked nodes and one is already cordoned
- **THEN** that node counts as done, and nothing is written to it

### Requirement: Node actions require confirmation
The system SHALL ask for confirmation naming the cluster and every node, and nothing SHALL change until the user confirms. Pressing Enter MUST NOT confirm. On a protected cluster, the confirm button SHALL appear only after the user types the node's name, or the cluster's name for several nodes.

#### Scenario: Drain one node
- **WHEN** the user chooses Drain on a node
- **THEN** a confirmation names the cluster and the node and says that its pods will be evicted, and nothing changes until the user confirms

#### Scenario: Enter does not confirm
- **WHEN** the confirmation is open and the user presses Enter
- **THEN** nothing changes

#### Scenario: Protected cluster
- **WHEN** the user drains one node on a protected cluster
- **THEN** the confirm button appears only after the user types the node's name

### Requirement: Drain evicts through the cluster
Draining SHALL cordon the node and then ask the cluster to evict its pods, using each pod's own grace period. The system MUST NOT delete the pods directly. The drain SHALL succeed once every pod it had to evict is gone from the node.

#### Scenario: Drain a node
- **WHEN** the user confirms draining a node that runs pods of a Deployment
- **THEN** the node is cordoned, those pods are evicted, and the drain succeeds after they are gone

#### Scenario: Replacement with the same name
- **WHEN** an evicted StatefulSet pod is recreated with the same name on another node
- **THEN** the drain counts the old pod as gone and does not evict the new one

#### Scenario: Pods that stay
- **WHEN** the node runs DaemonSet pods and static pods
- **THEN** the drain leaves them running and does not wait for them

### Requirement: Drain respects disruption budgets
When a disruption budget refuses an eviction, the system SHALL keep retrying that pod, and SHALL show the pod with the cluster's reason while it is blocked. It MUST NOT bypass the budget and SHALL have no time limit of its own.

#### Scenario: Budget allows it later
- **WHEN** an eviction is refused and the budget later allows it
- **THEN** the pod is evicted without the user doing anything

#### Scenario: Budget never allows it
- **WHEN** a budget keeps refusing an eviction
- **THEN** the dialog names that pod with the cluster's reason until the user cancels

### Requirement: Drain refuses to lose work by default
Unless the user allows it, the system SHALL refuse to drain a node that runs unfinished pods with no controller to recreate them, or with temporary volumes whose data would be lost. The confirmation SHALL offer a separate choice for each, both off. A refusal SHALL name the pods, and when found before cordoning it MUST leave the node unchanged.

#### Scenario: Pod with no controller
- **WHEN** the user drains a node running a pod that no controller manages, without allowing it
- **THEN** the drain fails naming that pod, and the node is not cordoned

#### Scenario: Allow and retry
- **WHEN** the user then allows evicting such pods and confirms again
- **THEN** the node drains, including that pod

#### Scenario: Pod with temporary data
- **WHEN** the user drains a node running a Deployment's pod that has an `emptyDir` volume, without allowing it
- **THEN** the drain fails naming that pod, and the node is not cordoned

#### Scenario: Finished pod
- **WHEN** the only pod with no controller has already finished
- **THEN** the drain does not ask for permission to evict it

### Requirement: Drain shows its progress
While draining, the dialog SHALL show the current node, how many of its pods are gone out of the total, and the blocked pods. Several nodes SHALL be drained one at a time.

#### Scenario: Partly drained
- **WHEN** 7 of a node's 12 pods are gone
- **THEN** the dialog shows 7 of 12 for that node

#### Scenario: Several nodes
- **WHEN** the user drains three checked nodes
- **THEN** the second node is not cordoned until the first has finished or failed

### Requirement: A drain can be cancelled
Cancelling or closing the dialog SHALL stop the drain at once, with no further evictions. The node SHALL stay cordoned, and pods already evicted SHALL stay evicted. The dialog SHALL say so before the user cancels.

#### Scenario: Cancel while blocked
- **WHEN** the user cancels a drain that a disruption budget is blocking
- **THEN** no further eviction is requested, and the node stays cordoned

### Requirement: Node actions report each result
The system SHALL name every node that failed with the reason, and confirming again SHALL retry only those. A failed node MUST NOT stop the remaining ones. When the cluster rejects an eviction for any reason other than a disruption budget, the drain SHALL continue with the node's other pods and then fail, naming each such pod and its error.

#### Scenario: Denied
- **WHEN** the user's account may not update nodes and the user confirms cordoning one
- **THEN** the confirmation shows the cluster's denial for that node, and nothing changes

#### Scenario: One eviction is denied
- **WHEN** the cluster denies evicting one of a node's five pods
- **THEN** the other four are evicted, and the drain then fails naming the denied pod and the error

### Requirement: Checked nodes
When nodes are checked, the table SHALL offer to cordon, uncordon, or drain them next to deleting them, and they SHALL stay checked afterward.

#### Scenario: Cordon selected
- **WHEN** the user checks two nodes and chooses Cordon selected
- **THEN** a confirmation lists the cluster and both nodes
