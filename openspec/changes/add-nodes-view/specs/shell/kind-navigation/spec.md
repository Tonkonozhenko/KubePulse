# Spec Delta

## MODIFIED Requirements

### Requirement: Kinds are grouped
The sidebar SHALL list the kinds a connected cluster serves in named, collapsible groups, using the category each view declares. Groups SHALL appear in contribution order, with undeclared kinds last, and all declared groups SHALL start expanded.

#### Scenario: Built-in groups
- **WHEN** the user selects a connected cluster
- **THEN** the sidebar shows Cluster, Workloads, Network, Config, Storage, and Access control in that order, each listing only the kinds the cluster serves

#### Scenario: Empty group
- **WHEN** a cluster serves none of a group's kinds
- **THEN** that group is not shown

#### Scenario: Collapse a group
- **WHEN** the user collapses a group
- **THEN** its kinds are hidden, and they stay hidden while the user switches clusters during the session

#### Scenario: Extension category
- **WHEN** an extension declares a view in a new category
- **THEN** that category appears as its own group after the groups contributed before it

