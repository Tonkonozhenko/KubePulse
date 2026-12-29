# Spec Delta

## MODIFIED Requirements

### Requirement: Cluster-scoped work ends with disconnection
Disconnecting a cluster SHALL stop all of its data streams, shells, log streams, port-forwards, and node drains, and SHALL release its cached data.

#### Scenario: User disconnects a cluster with active work
- **WHEN** the user disconnects a cluster that has active shells, port-forwards, or drains
- **THEN** the system warns the user first, then stops that work and releases the session's memory

#### Scenario: Session ends during a drain
- **WHEN** the session ends while a node is draining
- **THEN** no further evictions are requested, and the drain is reported as failed because the cluster is not connected
