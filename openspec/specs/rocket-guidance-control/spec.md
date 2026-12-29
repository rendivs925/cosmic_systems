# Rocket Guidance Control Specification

## Purpose

Defines the separation of guidance, control, actuation, and physics for the rocket: guidance computes targets, control commands actuators, actuation applies physical limits, and physics integrates the actual state, with no layer directly manipulating the rocket's motion.
## Requirements
### Requirement: Guidance, control, actuation, and physics are separate

The system SHALL implement guidance, control, actuation, and physics as distinct concepts with explicit ordering and no cross-layer direct state manipulation.

#### Scenario: Ordered pipeline

- **WHEN** the flight loop runs
- **THEN** guidance runs before control, control before actuation, and actuation before physics integration

#### Scenario: No layer teleports the rocket

- **WHEN** guidance, control, or actuation act
- **THEN** none of them directly writes the rocket's transform or physical motion; they produce commands consumed by physics

### Requirement: Guidance produces targets

Guidance SHALL compute desired trajectory targets, including attitude and throttle targets for ascent and orbit insertion, from the mission and current state without controlling actuators directly. Control SHALL preserve guidance throttle targets while computing attitude-control outputs.

#### Scenario: Ascent guidance target

- **WHEN** a launch is in progress
- **THEN** guidance produces a target attitude and throttle for the current ascent phase

#### Scenario: Orbit insertion target

- **WHEN** the mission requires orbit insertion
- **THEN** guidance provides the target state, attitude, and throttle required to reach the insertion objective

#### Scenario: Corrupt vehicle state cuts off guidance

- **WHEN** guidance runs with a non-finite position, velocity, attitude, angular velocity, or mass
- **THEN** throttle is zero and the target attitude is finite (the normalized valid held attitude or identity), never a non-finite command

#### Scenario: Non-finite guidance inputs fail closed

- **WHEN** landing, entry, ascent-pitch, orbital-transfer, attitude, or entry-burn guidance receives a non-finite or invalid state, configuration limit, orbit parameter, command, or plan
- **THEN** it returns finite neutral or cutoff targets (zero thrust, zero pitch/bank/range error, vertical/identity attitude, no departure burn, no new ignition, and cutoff of an already-started entry burn) without panicking or injecting `NaN`

### Requirement: Control commands actuators

The control layer SHALL convert guidance attitude targets and current state into gimbal and RCS commands using a controller, while preserving the throttle target produced by guidance for actuation.

#### Scenario: Attitude convergence

- **WHEN** the rocket attitude differs from the commanded target
- **THEN** control produces commands that drive the attitude toward the target with bounded overshoot

#### Scenario: Shortest-rotation error

- **WHEN** target and current attitudes differ, including when either stored
  quaternion has the opposite sign for the same physical attitude
- **THEN** the attitude error vector and its magnitude describe the shortest
  rotation in `[0, 180°]` and are invariant under negating either quaternion

#### Scenario: Command bounds

- **WHEN** the controller produces a command
- **THEN** it is bounded to actuator limits before being applied

#### Scenario: Non-finite control inputs fail closed

- **WHEN** the attitude controller receives a non-finite target, current attitude, angular rate, inertia, gain, or timestep
- **THEN** it returns zero torque without poisoning a previously finite integral, and a corrupt integral is discarded

#### Scenario: Non-finite attitude proposals are discarded

- **WHEN** an arbitration winner supplies a non-finite or zero-norm target attitude from the player, assist, or autopilot
- **THEN** arbitration holds the last resolved valid target attitude instead of forwarding the broken quaternion to control

#### Scenario: Insertion throttle preservation

- **WHEN** guidance commands a nonzero insertion throttle
- **THEN** control SHALL NOT replace it based solely on the current mission phase

### Requirement: Actuation enforces physical limits

The actuation layer SHALL apply physical actuator constraints (gimbal range, throttle slew, RCS maximum) before forces/torques reach physics.

#### Scenario: Gimbal clamp

- **WHEN** a gimbal command exceeds the engine range
- **THEN** the actuation layer clamps it to the range

#### Scenario: Throttle slew

- **WHEN** a throttle command changes faster than the actuator allows
- **THEN** the actuation layer limits the rate of change

#### Scenario: Non-finite actuation inputs fail closed

- **WHEN** a throttle, deflection, gimbal, RCS torque, engine operating-point, or actuator-limit input is non-finite or otherwise invalid
- **THEN** actuation and propulsion fail closed to finite cutoff/neutral/zero outputs without panicking or injecting `NaN`

#### Scenario: RCS allocation and propellant accounting reject invalid inputs

- **WHEN** an RCS allocation receives an invalid timestep, tank inventory, torque command, cluster parameter, or thruster property, or propellant accounting receives a non-finite/negative flow, duration, or inventory
- **THEN** the allocation produces zero torque/duty/propellant with `saturated = true`, and propellant accounting neither consumes nor creates propellant and returns finite fields

### Requirement: Physics remains authoritative

Physics SHALL integrate forces and torques from the actuated commands and external forces (gravity, aero); guidance/control/actuation SHALL NOT write physical state directly.

#### Scenario: Physics integration of commands

- **WHEN** actuated commands and external forces are available
- **THEN** physics integrates them into new translational and rotational state

#### Scenario: Closed loop

- **WHEN** the flight loop iterates
- **THEN** guidance reads the latest integrated state to compute the next targets

### Requirement: Guidance uses authoritative flight conditions
Guidance SHALL use the authoritative atmosphere-relative dynamic pressure when evaluating ascent, reentry, and descent constraints.

#### Scenario: Reentry dynamic-pressure gate
- **WHEN** reentry guidance evaluates a vehicle traversing the atmosphere
- **THEN** its phase and bank constraints use dynamic pressure derived from the current atmosphere-relative velocity

### Requirement: Reentry bank guidance preserves steering sign and constraint authority

Reentry bank guidance SHALL steer crossrange with one left-negative bank sign
convention in both corridor-tracking and constraint-violation states. The
enhanced law SHALL increase bank magnitude on constraint violations or approach
even when the reference bank is zero, and a downrange magnitude adjustment SHALL
not invert the bank direction.

#### Scenario: Crossrange steering sign

- **WHEN** the vehicle is within the corridor and the recovery target lies to
  its left (positive crossrange)
- **THEN** guidance commands a negative bank, and a target to its right
  commands a positive bank

#### Scenario: Constraint correction with zero reference bank

- **WHEN** the enhanced law sees a violated or approaching constraint while the
  reference bank is zero
- **THEN** it commands a nonzero bank magnitude with the crossrange steering
  sign instead of dropping the correction

### Requirement: Ascent target inclination follows the launch site

Ascent and orbit-insertion guidance SHALL derive the target orbital inclination
from the active launch site's latitude rather than a fixed reference value, so
the flown ascent plane matches the site the vehicle launches from.

#### Scenario: Latitude-equal prograde inclination

- **WHEN** ascent guidance is initialized for a launch site at latitude `phi`
- **THEN** the target inclination used for the ascent heading equals `|phi|`
  and a due-east launch reaches that plane

#### Scenario: Unreachable inclination holds vertical

- **WHEN** the derived target inclination cannot produce a safe local launch
  heading
- **THEN** guidance holds the vehicle vertical rather than entering a wrong
  ascent plane

#### Scenario: Telemetry reports the derived target

- **WHEN** telemetry exposes the configured target inclination
- **THEN** the reported value is the inclination derived from the launch site,
  not a hardcoded reference latitude

#### Scenario: Control allocation shares the retro-propulsion thrust scale

- **WHEN** retro-propulsion reduces effective thrust during a powered or
  landing phase
- **THEN** control gimbal allocation and its delivered-torque residual use the
  same effective thrust multiplier as the propulsion force path

### Requirement: Ascent plane steering cancels inherited out-of-plane velocity

For an off-nominal target inclination above the launch site's geocentric
latitude, ascent horizontal steering SHALL track the target launch plane and
remove out-of-plane velocity already carried into flight, so the rotating
surface velocity's cross-plane component does not remain uncorrected until
orbit insertion.

#### Scenario: Off-nominal inclination target

- **WHEN** the target orbital inclination exceeds the launch site's geocentric
  latitude by more than the configured steering threshold and the vehicle
  carries horizontal velocity out of the target plane
- **THEN** ascending guidance biases its horizontal thrust direction opposite
  the out-of-plane velocity, bounded in angle, while preserving the target
  plane's prograde along-track direction

#### Scenario: Nominal due-east launch unchanged

- **WHEN** a launch targets the site's latitude-equal minimum-inclination
  due-east plane
- **THEN** the existing geometric launch heading is used unchanged, preserving
  the committed nominal/recovery trajectory

#### Scenario: Invalid steering geometry fails closed to the prior heading

- **WHEN** position, velocity, or heading is non-finite, horizontal, or
  has no forward component
- **THEN** plane steering returns no replacement direction and the caller keeps
  its existing finite heading/attitude
