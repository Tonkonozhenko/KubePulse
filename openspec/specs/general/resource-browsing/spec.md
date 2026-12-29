# general/resource-browsing Specification

## Purpose
Lets users see and inspect every resource kind in a cluster through live tables that stay smooth at 10k pods in each cluster.

## Requirements

### Requirement: Every served resource kind is browsable
The system SHALL discover resource kinds from the cluster's API and offer a view for each listable kind, including custom resources, without kind-specific support.

#### Scenario: Built-in resource kinds
- **WHEN** the user connects to a cluster
- **THEN** the navigation lists the cluster, workload, network, config, storage, and access-control kinds the cluster serves

#### Scenario: Custom resource kind
- **WHEN** a cluster serves a custom resource kind
- **THEN** the user can list and inspect its objects, and any printer columns it declares appear in the table

#### Scenario: Custom resource definition added
- **WHEN** a custom resource definition is installed while the session is connected
- **THEN** its kind appears in the navigation without reconnecting

### Requirement: Namespace scoping
The system SHALL let the user view namespaced resources across all namespaces or restricted to a selected set of namespaces, chosen from a searchable multiselect on the table of every namespaced kind. Each row of a namespaced table SHALL also offer a button beside its namespace that restricts the selection to that namespace alone.

#### Scenario: Select namespaces
- **WHEN** the user selects two namespaces
- **THEN** the table shows only objects from those namespaces

#### Scenario: Filter by the namespace of a row
- **WHEN** the user presses the filter button beside a namespace in a row
- **THEN** that namespace becomes the only one selected, and the object in that row does not open

#### Scenario: Default selection
- **WHEN** the user has selected no namespaces on a cluster
- **THEN** the control reads all namespaces, and the table shows objects from every namespace

#### Scenario: Clear the selection
- **WHEN** the user clears the selection
- **THEN** the table shows objects from every namespace

#### Scenario: Search namespaces
- **WHEN** the user types in the multiselect
- **THEN** the list narrows to matching namespaces, and namespaces already selected stay selected

#### Scenario: Custom resources
- **WHEN** the user views a namespaced custom resource kind
- **THEN** the multiselect is available, the same as on built-in kinds

### Requirement: Live resource tables
Resource tables SHALL reflect cluster changes without manual refresh.

#### Scenario: Object added or removed
- **WHEN** an object is created or deleted in the cluster
- **THEN** the table reflects the change within 2 seconds under normal network conditions

#### Scenario: Selection during updates
- **WHEN** rows change while the user has a row selected
- **THEN** the selection stays on the same object

### Requirement: Sorting and filtering
The system SHALL let the user sort by any visible column and filter by text and by labels.

#### Scenario: Filter by text
- **WHEN** the user types a filter
- **THEN** only objects matching the filter remain, and the row count updates

#### Scenario: Filter by label
- **WHEN** the user filters with a label selector
- **THEN** only objects with matching labels remain

### Requirement: Scale at 10k pods per cluster
With 10,000 pods in each connected cluster, the interface SHALL sustain at least 60 frames per second while scrolling on a reference machine.

#### Scenario: Scrolling a large table
- **WHEN** the user scrolls a table of 10,000 pods
- **THEN** rendering stays at 60 frames per second or higher, and row content appears without placeholders

#### Scenario: Sorting and filtering a large table
- **WHEN** the user sorts or filters a table of 10,000 pods
- **THEN** the result appears within 100 milliseconds, and the interface never stops responding

### Requirement: Stability under update bursts
Bursts of cluster changes MUST NOT reduce interface responsiveness or cause the visible state to fall behind the cluster permanently.

#### Scenario: Large rollout
- **WHEN** a burst of 1,000 object changes per second arrives for 30 seconds
- **THEN** the interface stays at 60 frames per second or higher, and the table matches the cluster within 2 seconds after the burst ends

### Requirement: Bounded memory use
The application SHALL use no more than 500 MiB of memory with one connected cluster showing 10,000 pods, and each additional such cluster SHALL add no more than 200 MiB.

#### Scenario: Memory at scale
- **WHEN** one cluster with 10,000 pods is connected and its pod table has been open for 10 minutes
- **THEN** application memory stays at or below 500 MiB

#### Scenario: Closing a view releases data
- **WHEN** no open tab has used a resource kind for 5 minutes
- **THEN** the system stops watching that kind and releases its cached data

### Requirement: Resource detail view
The system SHALL show an object's metadata, status, conditions, related events, and owner references when the user opens it.

#### Scenario: Open an object
- **WHEN** the user opens an object from a table
- **THEN** its details appear, including its recent events

#### Scenario: Owner navigation
- **WHEN** an object has an owner reference
- **THEN** the user can navigate to the owning object

### Requirement: Secret values hidden by default
The system MUST keep Secret values hidden until the user explicitly reveals them.

#### Scenario: Open a Secret
- **WHEN** the user opens a Secret
- **THEN** its keys are listed and its values stay hidden until revealed

### Requirement: Resource deletion requires confirmation
The system SHALL require explicit confirmation naming the cluster, namespace, and object before deleting a resource.

#### Scenario: Delete one object
- **WHEN** the user chooses to delete an object
- **THEN** a confirmation shows the cluster, namespace, and object name, and nothing is deleted until the user confirms

### Requirement: Namespace selection is per cluster
Each cluster SHALL have one namespace selection, shared by every namespaced kind and every tab on that cluster. It SHALL last until the application exits and SHALL NOT be saved.

#### Scenario: Open another kind
- **WHEN** the user selects a namespace on Pods and then opens Deployments on the same cluster
- **THEN** Deployments opens restricted to that namespace

#### Scenario: Two tabs on one cluster
- **WHEN** two tabs show namespaced kinds on the same cluster and the user changes the selection in one
- **THEN** both tables and both controls update

#### Scenario: Another cluster
- **WHEN** the user changes the selection on one cluster
- **THEN** tables on other clusters do not change

#### Scenario: Reconnect
- **WHEN** the user disconnects from a cluster and connects again without restarting
- **THEN** the selection still applies

#### Scenario: Restart
- **WHEN** the application restarts
- **THEN** every cluster starts on all namespaces

### Requirement: Cluster-scoped kinds ignore the selection
Tables of cluster-scoped kinds SHALL NOT show the namespace control and SHALL show all their objects whatever the cluster's selection is.

#### Scenario: View a cluster-scoped kind
- **WHEN** a namespace is selected and the user opens Nodes
- **THEN** the table shows every node, and no namespace control appears

#### Scenario: Return to a namespaced kind
- **WHEN** the user goes from a cluster-scoped kind back to a namespaced kind
- **THEN** the cluster's selection still applies

### Requirement: Namespace choices stay current
The multiselect SHALL offer the cluster's namespaces and any namespace present in the table's objects, and SHALL update while the cluster changes, without reconnecting.

#### Scenario: Namespace with no objects of this kind
- **WHEN** a namespace holds no objects of the kind on screen
- **THEN** it is still offered

#### Scenario: Namespace created
- **WHEN** a namespace is created while the cluster is connected
- **THEN** it is offered within 2 seconds under normal network conditions, and the current selection does not change

#### Scenario: Namespaces cannot be listed
- **WHEN** the user is not allowed to list namespaces
- **THEN** the multiselect offers the namespaces present in the table and says that the list may be incomplete

### Requirement: Selected namespaces stay selected
A selected namespace SHALL stay selected and offered after it is deleted, until the user removes it. The system MUST NOT widen a selection on its own.

#### Scenario: Selected namespace deleted
- **WHEN** a selected namespace is deleted from the cluster
- **THEN** it stays selected, and the table keeps showing only the selected namespaces, even if that leaves it empty

#### Scenario: Last selected namespace removed by the user
- **WHEN** the user removes a deleted namespace from the selection
- **THEN** it is no longer offered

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

### Requirement: Pod status shows why a container is waiting
A pod's status SHALL be the first waiting container's reason when one exists, and its phase otherwise. The table and the detail panel MUST show the same status for the same pod.

#### Scenario: Crash-looping pod
- **WHEN** a pod's phase is `Running` and one of its containers is waiting with reason `CrashLoopBackOff`
- **THEN** the table and the detail panel both show `CrashLoopBackOff` in a danger-colored tag

#### Scenario: Pod with no waiting container
- **WHEN** no container in a pod is waiting
- **THEN** its status is its phase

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

#### Scenario: Actions on a node
- **WHEN** the user views the Nodes table
- **THEN** each row offers Cordon or Uncordon, Drain, Edit, and Delete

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

### Requirement: Selecting rows with checkboxes
Every table SHALL show a pinned checkbox column. Checking rows MUST NOT open the detail panel, and it SHALL be independent of the row whose details are open.

#### Scenario: Toggle one row
- **WHEN** the user clicks a row's checkbox
- **THEN** only that row's checked state changes

#### Scenario: Open details while rows are checked
- **WHEN** rows are checked and the user clicks another row outside its checkbox
- **THEN** that row's details open, and the checked rows do not change

#### Scenario: Select every row shown
- **WHEN** the user clicks the header checkbox and any shown row is unchecked
- **THEN** every row shown becomes checked

#### Scenario: Clear from the header
- **WHEN** the user clicks the header checkbox and every shown row is checked
- **THEN** no row stays checked

### Requirement: Shift-selecting a range
Shift+click on a checkbox SHALL check every row between the last row whose checkbox was clicked and this row, inclusive, in the order shown. It SHALL add to the rows already checked, and MUST NOT uncheck any row.

#### Scenario: Range downward
- **WHEN** the user clicks row 3's checkbox and then Shift+clicks row 7's
- **THEN** rows 3 through 7 are checked

#### Scenario: Range upward
- **WHEN** the user clicks row 7's checkbox and then Shift+clicks row 3's
- **THEN** rows 3 through 7 are checked

#### Scenario: Range after sorting
- **WHEN** the user clicks a row's checkbox, sorts the table, and then Shift+clicks another row's
- **THEN** the rows between those two objects in the new order are checked

#### Scenario: No earlier click
- **WHEN** the user Shift+clicks a checkbox with no earlier checkbox click in this table, or that row has left the table
- **THEN** only the clicked row becomes checked

### Requirement: Checked rows stay on their objects
Checked rows SHALL follow their objects through sorting and live updates. A row that leaves the table, including through a filter or namespace change, SHALL stop being checked, so hidden objects can never be deleted.

#### Scenario: Rows arrive above a checked row
- **WHEN** rows are added above a checked row
- **THEN** the same object stays checked

#### Scenario: Filter hides a checked row
- **WHEN** the user filters a table so that a checked row is hidden, and then clears the filter
- **THEN** that row is not checked

#### Scenario: Checked object deleted elsewhere
- **WHEN** a checked object is deleted from the cluster
- **THEN** the selected count drops by one

#### Scenario: Selecting at scale
- **WHEN** the user selects every row of a table of 10,000 pods
- **THEN** the table updates within 100 milliseconds and keeps scrolling at 60 frames per second or higher

### Requirement: Deleting several objects
When rows are checked, the table SHALL show how many and offer to delete them or clear the selection. The confirmation SHALL name the cluster and list every object with its namespace, and nothing SHALL be deleted until the user confirms.

#### Scenario: Confirm a multi-deletion
- **WHEN** the user chooses to delete three checked objects
- **THEN** a confirmation shows the cluster and those three objects with their namespaces, and nothing is deleted until the user confirms

#### Scenario: Enter does not confirm
- **WHEN** the confirmation is open and the user presses Enter
- **THEN** nothing is deleted

#### Scenario: Protected cluster
- **WHEN** the user deletes several objects on a protected cluster
- **THEN** the confirm button appears only after the user types the cluster's name

#### Scenario: Row action on a protected cluster
- **WHEN** the user deletes one object from its row on a protected cluster
- **THEN** the confirmation asks for the object's name, the same as deleting from the detail panel

### Requirement: Multi-deletion reports each result
The system SHALL report progress while deleting and SHALL name every object that failed with the cluster's error. A failure MUST NOT stop the remaining deletions, and an object already gone SHALL count as deleted.

#### Scenario: Some objects fail
- **WHEN** one of three deletions is denied
- **THEN** the other two are deleted, the confirmation stays open naming the denied object and the error, and only that object stays checked

#### Scenario: Retry
- **WHEN** the confirmation shows failures and the user confirms again
- **THEN** only the failed objects are retried

#### Scenario: Object already gone
- **WHEN** an object in the list no longer exists
- **THEN** it counts as deleted, and no failure is shown for it

#### Scenario: Cancel during deletion
- **WHEN** the user cancels while deletions are running
- **THEN** no further deletions start, and the objects already deleted stay deleted

#### Scenario: All objects deleted
- **WHEN** every deletion succeeds
- **THEN** the confirmation closes, and the deleted objects are no longer checked

#### Scenario: Open object is deleted
- **WHEN** a deletion removes the object open in the detail panel
- **THEN** the detail panel closes

### Requirement: Closing the detail panel
The detail panel SHALL have a close button. Closing it SHALL give its width back to the table and clear the highlighted row, so the same row can be opened again.

#### Scenario: Close the panel
- **WHEN** the user clicks the panel's close button
- **THEN** the panel closes, the table takes the full width, and no row is highlighted

#### Scenario: Reopen the same object
- **WHEN** the user closes the panel and clicks the same row
- **THEN** that object's details open

#### Scenario: Escape in the table
- **WHEN** the table has focus and the user presses Escape
- **THEN** the panel closes

#### Scenario: Checked rows survive closing
- **WHEN** rows are checked and the user closes the panel
- **THEN** the same rows stay checked

### Requirement: Detail panel keeps its identity and actions in view
The detail panel SHALL show the object's kind, name, status, and actions at its top, and they SHALL stay in place while its content scrolls.

#### Scenario: Scroll a long object
- **WHEN** the user scrolls down a long detail panel
- **THEN** the title, status, close button, and actions stay visible

#### Scenario: Too little room
- **WHEN** the panel's content is taller than the panel
- **THEN** a scrollbar shows, every section keeps its full height, and the user can scroll to the last one

### Requirement: Labels are shown as tags
The detail panel SHALL show each label as its own wrapping tag holding the full key and value. A button beside each tag SHALL replace the label selector of the table with that label, in the selector input too, and keep the panel open.

#### Scenario: Many labels
- **WHEN** an object has more labels than fit on one line
- **THEN** the tags wrap onto further lines, and none is cut off

#### Scenario: Filter by a label
- **WHEN** the user presses the filter button beside a label
- **THEN** the label selector reads that label, and the table shows only objects that have it

### Requirement: Conditions show their health
The detail panel SHALL show each condition as a compact tag reading its type and status, colored by whether that status is healthy for that type, and wrapping like labels. For types that describe a problem, True SHALL be unhealthy and False healthy. Each condition's reason and message SHALL be shown in one compact line under the tags, only for conditions that have them, and in the tag's tooltip.

#### Scenario: Healthy condition
- **WHEN** a condition of type `Ready` is True
- **THEN** it shows in the success color

#### Scenario: Unmet condition
- **WHEN** a condition of type `Ready` is False
- **THEN** it shows in the warning color, with its reason and message

#### Scenario: Problem condition inactive
- **WHEN** a condition of type `DiskPressure` is False
- **THEN** it shows in the success color

#### Scenario: Problem condition active
- **WHEN** a condition of type `DiskPressure` is True
- **THEN** it shows in the danger color

#### Scenario: Unknown condition
- **WHEN** a condition's status is Unknown
- **THEN** it shows in the warning color

#### Scenario: Many conditions stay compact
- **WHEN** a pod has five conditions and none has a reason or message
- **THEN** they show as five tags that wrap like labels, with no line per condition

### Requirement: Events show their severity
The detail panel SHALL show each event's type, reason, count, and message, with Warning events in the warning color.

#### Scenario: Warning event
- **WHEN** an object has a Warning event
- **THEN** its type shows in a warning-colored tag, and its message shows exactly as received

#### Scenario: No events
- **WHEN** the cluster holds no events for an object, for example because they have expired
- **THEN** the section says there are no recent events, rather than staying blank

### Requirement: Annotations are available
The detail panel SHALL list an object's annotations in a section that starts collapsed, and showing it SHALL reveal each full key and value. On a Secret, the panel MUST show annotation keys only, because an annotation can hold a copy of the Secret's data.

#### Scenario: Expand annotations
- **WHEN** the user expands the annotations of a Deployment
- **THEN** every annotation's key and full value appear

#### Scenario: Annotations on a Secret
- **WHEN** the user expands the annotations of a Secret
- **THEN** only the keys appear, and no value is shown

### Requirement: Table timestamps show as ages
A table cell in a timestamp column SHALL show the time elapsed since its value, in at most two units, from seconds up to years. The age SHALL stay current as time passes, and the exact value as received SHALL show on hover, in a copied cell, and in the detail panel.

#### Scenario: Recent object
- **WHEN** a pod was created 5 minutes and 30 seconds ago
- **THEN** its Created cell shows `5m30s`

#### Scenario: Older object
- **WHEN** a pod was created 3 days and 4 hours ago
- **THEN** its Created cell shows `3d4h`

#### Scenario: Age keeps up
- **WHEN** a table stays open while a minute passes
- **THEN** the ages shown grow by that minute without any change from the cluster

#### Scenario: Exact value on hover
- **WHEN** the user hovers over an age
- **THEN** a tooltip shows the timestamp exactly as received

#### Scenario: Not a time
- **WHEN** a timestamp column holds a value that is not a valid time, or a time in the future
- **THEN** the cell shows the value exactly as received

### Requirement: New objects stand out by color
On tables of every kind, the age in the Created column SHALL be colored by how new the object is. It SHALL show in the theme's info color up to one minute, then fade gradually to the normal text color, which it reaches at one day. The color SHALL stay current as time passes, whatever the table's sort is.

#### Scenario: New and old objects
- **WHEN** a table shows an object created seconds ago and another created days ago
- **THEN** the first one's age shows in the info color, and the other's in the normal text color

#### Scenario: Color fades
- **WHEN** an object created an hour ago is on screen
- **THEN** its age shows in a color between the two

### Requirement: Timestamp columns sort by age
Sorting a timestamp column ascending SHALL put the youngest object first, so that the ages shown increase down the table.

#### Scenario: Ascending sort
- **WHEN** the user sorts the Created column ascending
- **THEN** the most recently created object is first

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
