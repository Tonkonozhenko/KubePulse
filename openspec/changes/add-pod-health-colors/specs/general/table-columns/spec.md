# Spec Delta

## ADDED Requirements

### Requirement: Containers column fits as drawn
The Containers column SHALL be measured as its cells are drawn, including the ready count, the squares, and the gaps between them, so that a fitted column cuts off no square.

#### Scenario: Pods with different container counts
- **WHEN** the first rows of a Pods table arrive with pods of one, two, and five containers
- **THEN** the Containers column shows the five-container pod's count and all five squares

## MODIFIED Requirements

### Requirement: Actions column fits its buttons

The row actions column SHALL be exactly as wide as its buttons and the gaps between them, with no padding, so that it holds no empty space on either side of the buttons.

#### Scenario: Pod actions

- **WHEN** a Pod table shows its five row actions
- **THEN** the actions column starts at the first button's left edge and ends at the fifth button's right edge
