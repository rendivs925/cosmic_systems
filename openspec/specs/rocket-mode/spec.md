# Rocket Mode Specification

## Purpose

Defines the `cargo run -- rocket` application mode: how it is selected, how it composes the shared solar-system simulation, and which rocket-only systems it activates, without altering the existing solar-system or UFO modes.
## Requirements
### Requirement: Rocket mode is selectable via CLI

The system SHALL provide a `rocket` application mode selected by `cargo run -- rocket`.

#### Scenario: Launch rocket mode

- **WHEN** a user runs `cargo run -- rocket`
- **THEN** the application initializes the rocket flight mode and opens a window titled for rocket flight

#### Scenario: Solar mode remains default

- **WHEN** a user runs `cargo run` with no mode argument
- **THEN** the application initializes the normal solar-system simulation

#### Scenario: Craft mode is preserved

- **WHEN** a user runs `cargo run -- craft`
- **THEN** the application initializes the existing UFO/craft mode with its prior behavior

#### Scenario: Unknown mode argument

- **WHEN** a user passes a mode argument that is not `rocket` or `craft`
- **THEN** the application reports an invalid launch option without starting a mode

### Requirement: Craft-mode physics shares the vacuum-physics authority

Craft lift and ZPE power SHALL delegate to the single `vacuum_physics`
formulas used by the education panel rather than maintaining a second,
differently clamped implementation.

#### Scenario: Out-of-range duty cycle or pulse

- **WHEN** craft physics evaluates lift or ZPE power at duty cycle or pulse
  values outside `[0, 1]`
- **THEN** it produces the same clamped result as `vacuum_physics::lift_force`
  and `vacuum_physics::zpe_power`

#### Scenario: Non-finite vacuum-physics inputs fail closed

- **WHEN** lift, ZPE power, parametric gain, duty synergy, polarization
  gradient, or vacuum density receives non-finite or invalid inputs
- **THEN** lift, ZPE power, and polarization gradient return zero, while
  parametric gain, duty synergy, and vacuum density return their neutral finite
  values (1.0) instead of fabricating a maximum-clamped result

### Requirement: Rocket mode reuses shared solar-system infrastructure

The rocket mode SHALL compose the shared solar-system world (celestial bodies, gravity source data, rendering, camera plumbing, assets) rather than constructing a separate scene.

#### Scenario: Planets available in rocket mode

- **WHEN** rocket mode starts
- **THEN** the solar-system planets and moons are spawned in the shared world

#### Scenario: No duplicated world

- **WHEN** rocket mode starts
- **THEN** the application does not create a second, independent copy of the solar-system simulation

### Requirement: Rocket systems are isolated to rocket mode
Rocket-specific systems (physics, controls, camera, telemetry, and flight
presentation effects) SHALL be registered only in rocket mode and MUST NOT run
in solar or craft modes.

#### Scenario: Rocket systems absent from solar mode

- **WHEN** the application runs in solar mode
- **THEN** rocket physics, control, and flight-presentation systems are not registered and do not execute

#### Scenario: Rocket systems absent from craft mode

- **WHEN** the application runs in craft mode
- **THEN** rocket physics, control, and flight-presentation systems are not registered and do not execute

### Requirement: Mode selection is explicit and robust

Mode selection SHALL use an explicit parseable mode value rather than substring matching of raw arguments.

#### Scenario: Argument ordering is irrelevant

- **WHEN** a user passes the mode token in any position among other arguments
- **THEN** the mode is still recognized correctly

#### Scenario: No accidental substring match

- **WHEN** a non-mode argument contains the substring `craft` or `rocket`
- **THEN** it is not treated as a mode selector

### Requirement: Rocket camera mode changes are continuous
Rocket-mode camera changes SHALL transition from the currently rendered camera pose to the destination mode pose without modifying flight simulation state.

#### Scenario: Camera mode switch in ascent
- **WHEN** a user selects another rocket camera mode during ascent
- **THEN** the camera blends continuously from its displayed pose while continuing to follow the rendered rocket state

#### Scenario: Retargeted camera transition
- **WHEN** a user selects a second camera mode before a prior transition completes
- **THEN** the new transition starts from the current rendered camera pose without a discontinuity

### Requirement: Rocket presentation systems remain mode-isolated
Rocket-specific visual and audio presentation systems SHALL be registered only in Rocket mode and SHALL consume the shared simulation and rendering infrastructure rather than constructing a separate flight world.

#### Scenario: Rocket presentation in Rocket mode
- **WHEN** the application starts in Rocket mode
- **THEN** Rocket presentation systems are available after the shared world and Rocket vehicle are initialized

#### Scenario: No Rocket presentation in other modes
- **WHEN** the application starts in solar or craft mode
- **THEN** Rocket-specific engine, ground-effect, and audio presentation systems are not registered

### Requirement: Default launch uses a Papua presentation site
The default Earth Rocket launch SHALL use a validated Papua, Indonesia coastal-lowland geodetic anchor, sample its launch elevation and normal from the existing authoritative `TerrainSource`, and continue to convert it through the existing reference-frame authority.

#### Scenario: Default Rocket spawn
- **WHEN** Rocket mode spawns its default vehicle
- **THEN** the vehicle and visual-only launch facility are anchored at the configured Papua site using the terrain-derived surface position and normal

