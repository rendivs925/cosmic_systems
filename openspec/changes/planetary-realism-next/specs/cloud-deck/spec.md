## ADDED Requirements

### Requirement: Convective cells produce precipitation and lightning

The shared cloud field SHALL read the weather map's precipitation and convective
vigour channels to produce a visible precipitation shaft below convective cells
and to darken their base through increased extinction.

Lightning SHALL be a deterministic function of the body-fixed cell and the
presentation clock, SHALL be restricted to high-precipitation cells, and SHALL
be evaluated by one shared function for the deck, the terrain and the sea, so
the lit ground and the flashing deck cannot disagree about which column is
striking. The flash SHALL be additive radiance that survives the cloud shadow
dimming the direct beam, and SHALL be bounded relative to the local solar
irradiance.

Lightning MUST be presentation only and MUST NOT alter simulation state,
determinism, collision or any physics quantity.

#### Scenario: Storms are darker and taller

- **WHEN** a region of the weather map has high precipitation and convective
  vigour
- **THEN** that cell has a darker, thicker base and a precipitation shaft that
  does not share the clear-cell shape

#### Scenario: Flashes are deterministic

- **WHEN** the same body-fixed cell and presentation time are rendered twice
- **THEN** the same flash occurs with the same brightness and position

#### Scenario: Clear air stays clear

- **WHEN** a cell has low precipitation
- **THEN** it produces no shaft and no flash

#### Scenario: Ground and deck agree on the strike column

- **WHEN** a flash occurs above a surface view
- **THEN** the terrain and sea under that cell brighten from the same strike
  function the deck uses, rather than from an unrelated additive overlay

### Requirement: The deck accumulates across frames with rejection

The volumetric deck SHALL accumulate the stochastic march into a history buffer
and SHALL reject history at disocclusions and under camera motion so ghosting is
bounded. The blend SHALL be a convex combination of current and history, so no
accumulated sample can leave the range of the current frame.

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

### Requirement: Multiple scattering is not forward-peaked

The deck SHALL apply the forward silver-lining phase only to the first scattering
order. Higher orders SHALL use a near-isotropic phase and SHALL preserve the
existing octave energy series, so the change redistributes light without adding
or removing energy.

#### Scenario: Cloud bodies are not edge-lit

- **WHEN** the Sun is behind the observer and a cloud is optically thick
- **THEN** the body is lit by the diffuse orders and the silver lining is
  confined to the thin edge where the direct beam still survives

#### Scenario: Energy is unchanged

- **WHEN** the octave weights are summed at zero optical depth
- **THEN** the total equals the pre-change series (1.75 for three octaves), so
  only the direction of the higher-order light changed
