# staging-recovery Specification

## Purpose

Implements autonomous first-stage recovery: boostback burn guidance, grid-fin atmospheric control, landing-leg deployment, drone-ship station-keeping, and catch-tower operations so stages return for reuse.

## Requirements

### Requirement: Boostback burn guidance

The system SHALL compute a boostback burn that reverses the stage's downrange velocity and targets a recovery zone (RTLS pad, drone ship, or catch tower).

#### Scenario: RTLS boostback

- **WHEN** the stage separates and the mission is RTLS
- **THEN** guidance computes a boostback burn targeting the launch pad with margin for entry and landing

#### Scenario: Downrange drone ship boostback

- **WHEN** the mission targets a drone ship
- **THEN** guidance computes a partial boostback targeting the ship's predicted position at landing

#### Scenario: Unavailable boostback authority

- **WHEN** no usable engine thrust exists or the boostback state/mass is non-finite
- **THEN** boostback guidance commands zero throttle rather than saturating a zero-thrust division to full throttle

### Requirement: Grid-fin atmospheric control

The system SHALL control four grid fins to steer the stage during atmospheric entry and descent, modulating pitch/yaw/roll to follow the guidance trajectory.

#### Scenario: Grid-fin deflection limits

- **WHEN** guidance commands a grid-fin deflection
- **THEN** the actuation system clamps to the fin's mechanical range (+/-30 degrees typical)

#### Scenario: Hypersonic grid-fin effectiveness

- **WHEN** the stage is at hypersonic speeds
- **THEN** the control model accounts for reduced fin effectiveness and shock interactions

#### Scenario: Non-finite grid-fin inputs fail closed

- **WHEN** a flight-condition sample, deflection, or torque input is non-finite
- **THEN** grid-fin effectiveness is zero for non-finite Mach, invalid deflections produce no normal force, and the adapter adds no force or torque instead of injecting `NaN`

### Requirement: Landing leg deployment

The system SHALL deploy landing legs at a configured altitude/velocity gate and lock them down for touchdown.

#### Scenario: Leg deployment sequence

- **WHEN** the stage reaches the deployment trigger
- **THEN** legs extend and lock within a configured time, and the system verifies lock status

#### Scenario: Leg load at touchdown

- **WHEN** the stage touches down
- **THEN** the collision system computes leg loads and reports if they exceed design limits

#### Scenario: Landing-gear energy capacity includes gravity work

- **WHEN** deployed gear spring capacity is checked against a touchdown
- **THEN** the absorbed energy includes both the touchdown kinetic energy and
  the gravitational potential released over the strut stroke, and spring
  stiffness is sized so that total fits within the full stroke by spring work
  alone (damping is additional margin)

#### Scenario: Soft gear contact preserves body-origin velocity

- **WHEN** a resting vehicle on deployed legs has nonzero angular velocity
- **THEN** the gear step converts the corrected contact-point velocity back to
  the body geometric origin by subtracting the rotational lever-arm velocity,
  so spin is not injected into translation

#### Scenario: Support-polygon tip-over boundary

- **WHEN** a deployed-leg vehicle leans past the inradius
  `base_radius · cos(π / leg_count)` of its regular support polygon
- **THEN** it is treated as beyond its critical lean angle and topples; a
  bare-hull vehicle uses its circular radius and fewer than three legs cannot
  form a stable stance; a non-finite tilt or CoM height is treated as tipped over

#### Scenario: Topple rotation preserves an orthonormal attitude

- **WHEN** an armed ground-contact topple advances the vehicle's tilt
- **THEN** the body axes rotate about the horizontal pivot edge by the shortest
  arc to the new tilt, remain a unit orthonormal frame, and preserve roll

#### Scenario: Non-finite landing-gear inputs fail closed

- **WHEN** gear sizing, strut force/contact, lateral criteria, landing-mass
  rating, leg deployment, or topple-fall advance receives non-finite or
  negative invalid values
- **THEN** invalid sizing yields zero spring/damper capacity, invalid contact
  returns a finite zero-force outcome without injecting `NaN` into velocity or
  compression, criteria are not widened, deployment does not latch, and the
  topple fall stays finite and unchanged (non-finite initial tilt is upright)

### Requirement: Drone ship station-keeping

The system SHALL simulate a drone ship that holds position within a tolerance using its own thrusters, and the landing guidance targets the ship's predicted position.

#### Scenario: Ship position prediction

- **WHEN** the stage is in terminal descent
- **THEN** guidance uses the ship's reported position + predicted drift over the remaining time

#### Scenario: Ship motion compensation

- **WHEN** the ship moves due to waves/wind
- **THEN** the guidance divert adjusts the target point in real time

#### Scenario: Non-finite station-keeping inputs fail closed

- **WHEN** drone-ship state, prediction horizon, station-keeping gain or thrust limit, or station target is non-finite or invalid
- **THEN** prediction returns a finite fallback position/velocity, station-keeping thrust is zero, and the adapter skips corrupt ship state instead of integrating NaN

#### Scenario: Deck floats on the terrain sea-level datum

- **WHEN** a body-fixed drone-ship deck is anchored on a body with measured terrain
- **THEN** its sea-surface radius is the catalog mean radius plus the authoritative terrain source's `sea_level_height_m` at the deck coordinates (including Earth's geoid undulation and WGS-84 mean-sphere offset), not the bare mean-radius sphere

#### Scenario: Deck touchdown clears spin without injecting translation

- **WHEN** a stage touches or rests on the drone-ship deck with nonzero body
  angular velocity
- **THEN** the resolved body-origin velocity removes the contact-point
  rotational lever-arm term, matching terrain contact, and rotation is cleared

### Requirement: Catch tower chopstick capture

The system SHALL model a catch tower with articulated arms that can capture a descending stage by its hardpoints.

#### Scenario: Catch envelope

- **WHEN** the stage enters the tower's catch volume
- **THEN** the tower arms close on the hardpoints if position/velocity are within tolerances

#### Scenario: Capture success criteria

- **WHEN** the arms engage
- **THEN** success requires relative velocity < threshold, attitude within limits, and hardpoint alignment

#### Scenario: Non-finite capture state

- **WHEN** the stage position, velocity, attitude error, or a tower limit is non-finite
- **THEN** the verdict is the corresponding capture miss, never captured
