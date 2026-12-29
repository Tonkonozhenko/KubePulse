# Spec Delta

## ADDED Requirements

### Requirement: Columns can show a node's status and roles
An extension SHALL be able to declare a column on nodes that shows node status, and one that shows node roles. The host SHALL evaluate both without calling the extension and SHALL choose their colors itself.

#### Scenario: Built-in node columns
- **WHEN** the built-in Nodes view declares its Status and Roles columns
- **THEN** it does so through the contract, with nothing a plugin could not declare

#### Scenario: Declared on another kind
- **WHEN** an extension declares either column on a kind other than Node
- **THEN** the column is skipped and the problem is logged, the same as for an invalid column path

#### Scenario: Extension built for an earlier contract
- **WHEN** an extension built for contract version 1.4 loads
- **THEN** it loads, and its existing columns behave as before

### Requirement: Columns can hold quantities
An extension SHALL be able to declare that a column on any kind holds a resource quantity, such as `500m` or `16Gi`. The host SHALL sort it by amount, and SHALL show an amount in a binary unit in the largest one that fits, with the value as received on hover and when copied. Any other quantity SHALL show as received.

#### Scenario: Sort quantities
- **WHEN** a quantity column holds `1Gi` and `512Mi` and the user sorts it ascending
- **THEN** `512Mi` comes first

#### Scenario: Not a quantity
- **WHEN** a quantity column's path gives text that is not a quantity
- **THEN** the cell shows that text as received
