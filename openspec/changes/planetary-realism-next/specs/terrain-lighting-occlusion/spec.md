## ADDED Requirements

### Requirement: Screen-space contact occlusion refines the terrain bake

Terrain rendering SHALL add a screen-space contact occlusion term below the
resolution of the baked self-shadow/AO field. The term SHALL affect only the
ambient and sky contribution, MUST NOT change the direct-sun term, and SHALL be
disabled when the depth buffer is unavailable.

The baked occlusion remains authoritative for large-scale shadowing; the
screen-space term MUST NOT be used to replace or rescale the bake.

#### Scenario: Close ground reads as relief

- **WHEN** the camera is within metres of terrain
- **THEN** small crevices and contacts darken below the bake's texel scale while
  sunlit faces keep their direct-sun brightness

#### Scenario: Direct sun is untouched

- **WHEN** contact occlusion is active
- **THEN** the direct-sun radiance on an unoccluded surface is unchanged

#### Scenario: Missing depth buffer degrades safely

- **WHEN** the depth buffer is not available for the pass
- **THEN** the contact term is zero and the terrain is identical to the pre-change
  render
