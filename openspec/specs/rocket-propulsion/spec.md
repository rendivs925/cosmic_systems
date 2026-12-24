# Rocket Propulsion Specification

## Purpose

Defines physically consistent rocket propulsion: thrust derived from mass flow and specific impulse, throttle control, propellant consumption with variable mass, engine startup/shutdown, staging, and engine gimbal torque feeding the 6-DOF dynamics.
## Requirements
### Requirement: Thrust follows the rocket equation
The system SHALL compute thrust from mass flow rate and pressure-selected specific impulse as `T = m_dot * Isp * g0`. Engine catalog thrust SHALL represent full-throttle sea-level thrust; ambient pressure SHALL select the interpolated sea-level/vacuum ISP while the calibrated propellant mass flow remains pressure-independent.

#### Scenario: Thrust from ISP and mass flow
- **WHEN** an engine is throttled to a given level
- **THEN** thrust equals mass flow times pressure-selected specific impulse times standard gravity

#### Scenario: Vacuum ISP in space
- **WHEN** the rocket is above the significant atmosphere
- **THEN** thrust uses the vacuum ISP value and the same calibrated mass flow as at sea level

#### Scenario: Sea-level ISP in atmosphere
- **WHEN** the rocket is at standard sea-level pressure
- **THEN** thrust uses the configured sea-level ISP and catalog sea-level thrust

#### Scenario: Gimbal torque matches ambient thrust
- **WHEN** an engine gimbals at a non-sea-level ambient pressure
- **THEN** the torque calculation uses the same pressure-selected thrust as the translational force

### Requirement: Propellant consumption is mass-conserving

The system SHALL deplete propellant at `m_dot` per second and update the vehicle mass accordingly.

#### Scenario: Mass loss matches flow

- **WHEN** an engine burns at a constant throttle for time t
- **THEN** propellant mass decreases by m_dot times t and total mass decreases accordingly

#### Scenario: Propellant exhaustion

- **WHEN** propellant reaches zero
- **THEN** the engine shuts down and thrust drops to zero

#### Scenario: Non-finite vehicle inventory and delta-v fail closed

- **WHEN** active-vehicle mass, inertia, stage mass properties, or staged ideal
  delta-v receives non-finite, negative, out-of-range, or missing booster
  inventory values
- **THEN** mass and delta-v return zero, inertia and center of mass return
  zero, and stage properties return zero mass/inertia/center of mass/height
  instead of `NaN` or fabricated inventory

#### Scenario: Invalid engine thrust directions contribute no thrust or flow

- **WHEN** a running or startable engine has a non-finite or zero thrust-axis
  vector
- **THEN** that engine contributes zero thrust and zero mass flow in both
  direct and gimbaled stage thrust paths

### Requirement: Throttle control is explicit

The system SHALL accept a throttle command in a bounded range and apply it to engine thrust.

#### Scenario: Throttle range

- **WHEN** throttle is commanded outside the valid range
- **THEN** it is clamped to the engine's allowed minimum and maximum

#### Scenario: Zero throttle

- **WHEN** throttle is zero or engines are off
- **THEN** no thrust or mass flow occurs

### Requirement: Staging is supported

The system SHALL support multiple stages, shedding the spent stage's dry and residual mass and igniting the next stage.

#### Scenario: Stage separation

- **WHEN** the current stage is exhausted or separation is commanded
- **THEN** the spent stage mass is removed and the next stage's engines become active

#### Scenario: Final stage burnout

- **WHEN** the final stage's propellant is exhausted
- **THEN** no engines remain active and thrust is zero

#### Scenario: Corrupt staging inputs fail closed

- **WHEN** separation impulse, serial stage separation, parallel booster
  jettison, shed-stage accounting, or the ullage gate receives non-finite,
  negative, zero-direction, out-of-range, or incomplete inventory/state values
- **THEN** separation impulses leave the shared velocity unchanged (or zero if
  it is non-finite), stage separation returns the unchanged pre-separation
  state, parallel jettison returns no spent bodies so the adapter does not
  detach the boosters, shed-stage returns no stage, and the ullage gate blocks
  ignition

### Requirement: Engine gimbal produces torque

The system SHALL apply gimbal deflection within the engine's range to produce a torque about the rocket's center of mass from the engine thrust offset.

#### Scenario: Gimbal deflection torque

- **WHEN** an engine gimbals by an angle within its limit
- **THEN** a torque is produced proportional to thrust and the thrust-line offset from the center of mass

#### Scenario: Gimbal limits

- **WHEN** a gimbal command exceeds the engine range
- **THEN** the deflection is clamped to the engine's `gimbal_range_deg`

#### Scenario: Gimbal allocation matches running engines

- **WHEN** the control allocator inverts commanded torque into gimbal pitch/yaw
- **THEN** only engines in the Running state contribute to the inverted torque map; off or depleted engines are ignored and no running engine yields zero deflection

### Requirement: Propulsion feeds the dynamics pipeline

Thrust forces and gimbal torques SHALL be delivered to the 6-DOF force/torque accumulator; propulsion SHALL NOT write the rocket transform directly.

#### Scenario: Force and torque accumulation

- **WHEN** engines are active
- **THEN** thrust is added to the translational accumulator and gimbal torque to the rotational accumulator for integration

#### Scenario: Available thrust respects ignition budget

- **WHEN** guidance or staged delta-v asks for available thrust from an `Off`
  engine whose `ignition_count` has reached `max_ignitions`
- **THEN** that engine contributes zero thrust and mass flow; a `Running`
  engine at its final budget still contributes until shutdown

#### Scenario: Retro-propulsion scales force and gimbal torque equally

- **WHEN** retro-propulsion reduces effective thrust by its multiplier
- **THEN** translational force, gimbal torque, gimbal allocation, and the
  control gimbal-torque residual all use that same multiplier, and a corrupt
  multiplier fails closed to zero
