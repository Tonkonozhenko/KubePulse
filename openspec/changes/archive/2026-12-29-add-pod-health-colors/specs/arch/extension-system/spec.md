# Spec Delta

## ADDED Requirements

### Requirement: Columns can show a pod's containers and restarts
An extension SHALL be able to declare a column on pods that shows container state, and one that shows restarts. The host SHALL evaluate both without calling the extension and SHALL choose their colors itself.

#### Scenario: Built-in pod columns
- **WHEN** the built-in Pods view declares its Containers and Restarts columns
- **THEN** it does so through the contract, with nothing a plugin could not declare

#### Scenario: Declared on another kind
- **WHEN** an extension declares either column on a kind other than Pod
- **THEN** the column is skipped and the problem is logged, the same as for an invalid column path

#### Scenario: Extension built for an earlier contract
- **WHEN** an extension built for contract version 1.3 loads
- **THEN** it loads, and its existing columns behave as before
