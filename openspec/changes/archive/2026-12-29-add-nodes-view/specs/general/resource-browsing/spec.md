# Spec Delta

## MODIFIED Requirements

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

