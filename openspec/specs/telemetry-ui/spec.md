# telemetry-ui Specification

## Purpose

Provides a comprehensive flight telemetry UI: orbital elements panel, force-model trajectory prediction, terrain map overlay, and flight recorder with replay so operators can monitor, plan, and review missions.

## Requirements

### Requirement: Orbital elements panel

The system SHALL display real-time osculating orbital elements (semi-major axis, eccentricity, inclination, RAAN, argument of periapsis, true anomaly, period, apoapsis/periapsis altitude) relative to the current central body.

#### Scenario: Live orbital updates

- **WHEN** the rocket is in orbit
- **THEN** the panel updates each physics tick with current elements

#### Scenario: Target orbit comparison

- **WHEN** a target orbit is set (e.g., by guidance)
- **THEN** the panel shows current vs. target elements with deltas

#### Scenario: Equatorial element singularity

- **WHEN** the osculating orbit has no defined ascending node (i = 0° or 180°)
- **THEN** RAAN is reported as zero and the argument of periapsis is the
  longitude of periapsis measured from the fixed inertial reference x-axis, so
  the element set still reconstructs the authoritative state

### Requirement: Trajectory prediction

The system SHALL predict the future trajectory using the same force model as the
fixed flight integration when that model's data is authoritative, and fall back
to patched-conics propagation through SOI transitions otherwise, showing ground
track, apoapsis/periapsis markers, and encounter predictions.

#### Scenario: Force-model-consistent coast

- **WHEN** the vehicle state clears the surface and the selected force model's
  data is loaded
- **THEN** the displayed coast integrates that force model (two-body, degree-two
  J2, or lunar/solar third bodies) instead of a hard-coded two-body field
- **AND** the perturbing-body states are the start-epoch snapshot the fixed
  flight model last integrated, not a second stage-epoch ephemeris evaluation

#### Scenario: Missing force-model data

- **WHEN** the selected force model's required dataset is not loaded
- **THEN** the prediction does not silently integrate a lower-fidelity model
  under the same label; it falls back to the patched-conics path

#### Scenario: Multi-body propagation

- **WHEN** the trajectory crosses a planetary SOI boundary
- **THEN** the prediction switches central bodies and continues propagating

#### Scenario: Hierarchy-aware boundary

- **WHEN** the predicted body set declares parent relationships
- **THEN** the central body changes at the declared Laplace sphere-of-influence
  boundary, choosing the innermost declaring body
- **AND** a body set without declared parents keeps the acceleration-dominance
  fallback, which differs by 3.57× for Earth–Sun

#### Scenario: Invalid sphere-of-influence inputs fail closed

- **WHEN** the orbital semi-major axis or body/parent mass is non-finite or
  non-positive
- **THEN** the sphere-of-influence radius is zero rather than `NaN`

#### Scenario: Maneuver nodes

- **WHEN** the user places a maneuver node
- **THEN** the predicted trajectory updates to include the impulse

#### Scenario: Near-parabolic display horizon

- **WHEN** a bound osculating orbit is within 1 % of escape
- **THEN** the displayed arc is bounded to ten local circular periods, so
  sampling cannot produce multi-day chords or a false closed orbit

#### Scenario: Open-conic impact

- **WHEN** an open conic is still before a periapsis that lies below the surface
- **THEN** the prediction stops at the impact intersection and does not draw a
  long arc through the planet

### Requirement: Terrain map overlay

The system SHALL render a 2D map projection of the current planetary body with terrain coloring, the rocket's ground track, landing site markers, and the predicted impact point.

#### Scenario: Ground track rendering

- **WHEN** the rocket is over a planetary body
- **THEN** the map shows the past and predicted ground track

#### Scenario: Landing site marker

- **WHEN** a landing target is active
- **THEN** the map shows the target with uncertainty ellipse

#### Scenario: Ground track uses the body-fixed authority

- **WHEN** the map renders a historical or predicted ground-track sample
- **THEN** that sample is converted through the shared kernel body-fixed
  orientation at its own epoch, not a catalog spin with a mission-relative
  phase, so it agrees with the current marker and the impact point

### Requirement: Flight recorder and replay

The system SHALL record a complete fixed-tick simulation snapshot (position, velocity, attitude, mass, throttle, gimbal, guidance mode, atmospheric state, terrain contacts, thermal/recovery state, propulsion/stage state, timestamp, and entity identity) separately from lower-rate telemetry at a configurable retention capacity, and support deterministic replay.

#### Scenario: Continuous recording

- **WHEN** the simulation runs in rocket mode
- **THEN** state is appended to a circular buffer or file at the configured sample rate

#### Scenario: Deterministic replay

- **WHEN** a recorded flight is replayed
- **THEN** restoring the same selected snapshot reproduces the exact recorded state bit-for-bit while live physics integration is paused

#### Scenario: Replay scrubbing

- **WHEN** the user seeks in the replay timeline
- **THEN** the simulation restores the selected snapshot and the UI updates without rewinding the live simulation clock

#### Scenario: Invalid patched-conic inputs fail closed

- **WHEN** a patched-conics trajectory prediction receives no bodies, a
  non-finite/non-positive body property, parent index, horizon, step, or stop
  radius, or a non-finite state
- **THEN** the infallible prediction returns an empty trajectory without
  panicking, and the maneuver-prediction entry points return `InvalidState`
  instead of producing `NaN` samples
