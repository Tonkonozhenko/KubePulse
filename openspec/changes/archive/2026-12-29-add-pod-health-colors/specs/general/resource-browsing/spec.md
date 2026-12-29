# Spec Delta

## ADDED Requirements

### Requirement: Pod tables show each container's state
A Pods table SHALL have a Containers column showing one colored square per container in the pod's order, with no count. Copying a cell SHALL give how many containers are ready out of the total. Init containers that keep running as sidecars SHALL be included, and other init containers SHALL NOT. After ten squares, the rest SHALL be summarized as a number colored by the worst of them.

#### Scenario: One container not ready
- **WHEN** a pod has two containers and only the first is ready
- **THEN** the cell shows two squares, the first in the success color, and copying it gives `1/2`

#### Scenario: Sidecar
- **WHEN** a pod has one regular container and one init container that keeps running as a sidecar, and both are ready
- **THEN** the cell shows two squares

#### Scenario: Finished init container
- **WHEN** a pod's ordinary init container has completed
- **THEN** it has no square

#### Scenario: Many containers
- **WHEN** a pod has 13 containers and one of the last three is failing
- **THEN** the cell shows ten squares followed by `+3` in the danger color

### Requirement: Container colors follow container state
A container SHALL show in the success color when it is running and ready, in the warning color when it is starting or running but not ready, in the danger color when it cannot start or ended with an error, and in the neutral style when it completed successfully or has no reported state.

#### Scenario: Probe not passing
- **WHEN** a container is running and its readiness or startup probe has not passed
- **THEN** its square is warning colored

#### Scenario: Container being created
- **WHEN** a container is waiting with reason `ContainerCreating` or `PodInitializing`
- **THEN** its square is warning colored

#### Scenario: Container cannot start
- **WHEN** a container is waiting with any other reason, such as `CrashLoopBackOff` or `CreateContainerError`
- **THEN** its square is danger colored

#### Scenario: Container ended
- **WHEN** one container ended with exit code 0 and another with exit code 137
- **THEN** the first square is neutral, and the second is danger colored

### Requirement: Container details on hover
Hovering over a Containers cell SHALL list every counted container by name with its state in words, and the cluster's reason exactly as received when there is one, so that no state depends on color alone.

#### Scenario: Hover over the cell
- **WHEN** the user hovers over the cell of a pod whose container `app` is ready and whose container `proxy` is waiting with reason `ImagePullBackOff`
- **THEN** the tooltip says that `app` is ready and that `proxy` is waiting, with `ImagePullBackOff`

### Requirement: Containers column sorts and filters by health
Sorting the Containers column descending SHALL put pods with failing containers first, then pods with containers needing attention, then the rest, and among equals the pod with more affected containers first. The table's text filter SHALL match container reasons.

#### Scenario: Find unhealthy pods
- **WHEN** the user sorts the Containers column descending
- **THEN** pods with a failing container come before pods with a container that is not ready, which come before healthy pods

#### Scenario: Filter by reason
- **WHEN** the user filters by `ImagePullBackOff`
- **THEN** every pod with a container waiting for that reason is shown

### Requirement: Pod status color reflects problems
A pod's status tag SHALL keep its text and SHALL be colored by the worst of that text and the pod's problems. A container that cannot start or ended with an error, including an init container, SHALL be a danger. A probe that has not passed, an unmet readiness gate, a pod that cannot be scheduled, and a pod being deleted SHALL be warnings. Ephemeral containers SHALL NOT affect the color. The table and the detail panel MUST show the same color.

#### Scenario: Readiness probe not passing
- **WHEN** a pod's phase is `Running` and a container's readiness probe is not passing
- **THEN** its status reads `Running` in a warning-colored tag

#### Scenario: Container ended with an error
- **WHEN** a pod's phase is `Running` and one of its containers ended with a non-zero exit code
- **THEN** its status reads `Running` in a danger-colored tag

#### Scenario: Init container crash-looping
- **WHEN** a pod's init container is waiting with reason `CrashLoopBackOff`
- **THEN** its status is danger colored

#### Scenario: Debugging session ended with an error
- **WHEN** a healthy running pod has an ephemeral container that ended with a non-zero exit code
- **THEN** its status stays success colored, and has no tooltip

#### Scenario: Pod being deleted
- **WHEN** a pod is being deleted and its containers are no longer ready
- **THEN** its status is warning colored, and the only problem given is that it is being deleted

#### Scenario: Finished pod
- **WHEN** a pod's phase is `Succeeded`
- **THEN** its status is success colored, although its containers are not ready

### Requirement: Pod problems are explained on hover
Hovering over the status of a pod with problems, in the table or the detail panel, SHALL list each problem with the container it affects, if any, and the cluster's reason exactly as received.

#### Scenario: Which probe
- **WHEN** the user hovers over the status of a pod whose container `app` is running with a readiness probe that is not passing
- **THEN** the tooltip names `app` and says its readiness probe is not passing

#### Scenario: Unschedulable pod
- **WHEN** the user hovers over the status of a pod that cannot be scheduled
- **THEN** the tooltip shows the scheduler's message as received

#### Scenario: Healthy pod
- **WHEN** a pod has no problems
- **THEN** its status has no tooltip

### Requirement: Restarts count every container
A pod's Restarts value SHALL be the total over its regular and sidecar containers, and the column SHALL sort by that total. When the last restart was less than an hour ago, the cell SHALL also show its age and be warning colored, and it SHALL return to normal as time passes. Hovering SHALL show the last restart's exact time and reason.

#### Scenario: Two containers restarted
- **WHEN** a pod's containers have restarted 2 and 3 times, most recently two days ago
- **THEN** its Restarts cell shows `5` in the normal text color

#### Scenario: Recent restart
- **WHEN** a pod has restarted 3 times, most recently 5 minutes ago
- **THEN** its Restarts cell shows `3 (5m)` in the warning color

#### Scenario: Restart is no longer recent
- **WHEN** an hour passes since the last restart with no change from the cluster
- **THEN** the cell shows only the total, in the normal text color

#### Scenario: Copy the cell
- **WHEN** the user copies a Restarts cell that shows `3 (5m)`
- **THEN** the copied text is `3`

### Requirement: Detail panel lists a pod's containers
A pod's detail panel SHALL list all its containers, including init, sidecar, and ephemeral ones marked as such. Each SHALL show its state in a tag with the same color as in the table, whether it is ready, its restart count, and, if it ended before, the last termination's reason, exit code, and time.

#### Scenario: Container killed for memory
- **WHEN** the user opens a pod whose container `app` is running after its last run ended with reason `OOMKilled` and exit code 137
- **THEN** the section shows `app` as running, with its restart count and a last termination of `OOMKilled`, exit code 137, and its time

#### Scenario: Init container
- **WHEN** the user opens a pod with an init container that completed
- **THEN** the section lists it, marked as an init container, in the neutral style

#### Scenario: Another kind
- **WHEN** the user opens an object that is not a pod
- **THEN** no containers section appears

## MODIFIED Requirements

### Requirement: Statuses show their health
The system SHALL show a recognized status as a tag colored by health, in tables and in the detail panel. The status text MUST stay visible and exactly as received, so health never depends on color alone. An unrecognized status SHALL appear in the neutral style. A pod with problems SHALL take a more severe color than its status text alone would give.

#### Scenario: Healthy status
- **WHEN** an object's status is `Running`, `Bound`, or `Succeeded`, and it is not a pod with problems
- **THEN** the status shows that text in a success-colored tag

#### Scenario: Status needing attention
- **WHEN** an object's status is `Pending` or `ContainerCreating`
- **THEN** the status shows that text in a warning-colored tag

#### Scenario: Failed status
- **WHEN** an object's status is `Failed` or `CrashLoopBackOff`
- **THEN** the status shows that text in a danger-colored tag

#### Scenario: Unrecognized status
- **WHEN** a custom resource reports a status the system does not recognize
- **THEN** the status shows that text in the neutral style

#### Scenario: Custom resource status column
- **WHEN** a custom resource declares a printer column named Status, Phase, or State, in any letter case
- **THEN** its table shows that column as a status

#### Scenario: Theme change
- **WHEN** the user changes theme
- **THEN** status colors come from the new theme

### Requirement: Row actions
Every table SHALL show an actions column pinned to its right edge, and the same actions SHALL be available from a right-click menu on the row. Using one MUST NOT open the detail panel or change the checked rows.

#### Scenario: Actions on a pod
- **WHEN** the user views a Pods table
- **THEN** each row offers Logs, Shell, Edit, and Delete

#### Scenario: Actions on a restartable workload
- **WHEN** the user views a Deployments, StatefulSets, or DaemonSets table
- **THEN** each row offers Restart, Edit, and Delete

#### Scenario: Actions on a CronJob
- **WHEN** the user views a CronJobs table
- **THEN** each row offers Run now, Edit, and Delete

#### Scenario: Actions on another kind
- **WHEN** the user views a table of any other kind
- **THEN** each row offers Edit and Delete

#### Scenario: Wide table
- **WHEN** the user scrolls a table sideways
- **THEN** the actions column stays in view at the right edge

#### Scenario: Long table
- **WHEN** a table has more rows than fit and its vertical scrollbar shows
- **THEN** the scrollbar covers no action button

#### Scenario: Row moves while the menu is open
- **WHEN** rows change after the user opens a row's right-click menu
- **THEN** the chosen action applies to the object the user right-clicked
