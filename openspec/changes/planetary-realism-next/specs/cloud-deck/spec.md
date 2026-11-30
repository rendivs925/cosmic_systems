## ADDED Requirements

### Requirement: Convective cells produce precipitation and lightning

The shared cloud field SHALL read the weather map's precipitation and convective
vigour channels to produce a visible precipitation shaft below convective cells
and to darken their base through increased extinction. Lightning SHALL be a
deterministic function of the cell's body-fixed coordinates and the simulation
clock, SHALL be restricted to high-precipitation cells, and SHALL illuminate the
deck, the ground cloud shadow and the terrain through the same light path as the
Sun.

Lightning MUST be presentation only and MUST NOT alter simulation state,
determinism, collision or any physics quantity.

#### Scenario: Storms are darker and taller

- **WHEN** a region of the weather map has high precipitation and convective
  vigour
- **THEN** that cell has a darker, thicker base and a precipitation shaft that
  does not share the clear-cell shape

#### Scenario: Flashes are deterministic

- **WHEN** the same body-fixed cell and simulation time are rendered twice
- **THEN** the same flash occurs with the same brightness and position

#### Scenario: Clear air stays clear

- **WHEN** a cell has low precipitation
- **THEN** it produces no shaft and no flash

#### Scenario: Flash lights the ground through the deck

- **WHEN** a flash occurs above a surface view
- **THEN** the terrain under that cell brightens consistently with the deck's
  cloud shadow, rather than an unrelated additive overlay

### Requirement: The deck accumulates across frames with rejection

The volumetric deck SHALL accumulate the stochastic march into a history buffer
and SHALL reject history at disocclusions and under camera motion so ghosting is
bounded. The blend SHALL be a convex combination of current and history, so no
accumulated sample can leave the range of the current frame. When the history is
valid the march MAY run at reduced resolution and be upsampled with a
depth-aware filter.

#### Scenario: Static view converges

- **WHEN** the camera and the deck are static
- **THEN** successive frames reduce visible march noise rather than holding at a
  fixed per-frame noise level

#### Scenario: Camera motion does not smear

- **WHEN** the camera pans or the render origin rebases
- **THEN** history is rejected where the reprojection is invalid and the deck
  does not leave a trailing ghost

#### Scenario: Accumulation is bounded

- **WHEN** a sample is combined with history
- **THEN** the result lies between the current and historical radiance and cannot
  exceed the current frame's maximum
