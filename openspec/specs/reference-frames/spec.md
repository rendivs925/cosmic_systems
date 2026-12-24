# Reference Frames Specification

## Purpose

Defines the physical scale and reference-frame architecture for flight: how rocket dynamics use real meters in f64 while rendering stays in the visualization scale, and the authoritative conversions between solar-inertial, planet-centered, planet body-fixed, local tangent, and rocket-body frames.

## Requirements

### Requirement: Flight dynamics use real physical units

The rocket dynamics core SHALL operate in real SI units (meters, seconds, kilograms) independent of the visualization world scale used for rendering planets.

#### Scenario: Meter-based state

- **WHEN** the rocket dynamics integrates a state
- **THEN** position and velocity are expressed in meters and meters-per-second relative to a chosen frame

#### Scenario: Render mapping is explicit

- **WHEN** a rocket physical position is converted for rendering
- **THEN** the conversion applies the documented scale mapping between physical meters and display units

### Requirement: Reference-frame conversions are authoritative and single-sourced

The system SHALL provide one authoritative implementation for each frame
conversion, and other subsystems SHALL reuse it rather than re-implementing
coordinate math. The physical solar-system authority SHALL be barycentric
ICRF/J2000 f64 SI state at a TDB epoch; heliocentric, planet-centered,
body-fixed, local tangent, and render frames SHALL be explicitly derived from
that state.

#### Scenario: Shared conversion utilities

- **WHEN** any subsystem needs a frame conversion (gravity, aero, terrain, camera)
- **THEN** it calls the shared reference-frame module rather than duplicating the math

#### Scenario: Supported frames

- **WHEN** the reference-frame module is used
- **THEN** it supports barycentric ICRF/J2000, derived heliocentric,
  planet-centered inertial, planet body-fixed, local tangent (lat/lon/alt), and
  rocket-body frames

#### Scenario: Physical solar-system ephemeris boundary

- **WHEN** an ephemeris state enters flight physics
- **THEN** its position and velocity remain f64 barycentric ICRF/J2000 meters
  and meters-per-second until an explicit shared relative-frame conversion

#### Scenario: Render projection

- **WHEN** a physical solar-system position is projected for rendering
- **THEN** it is rebased in f64 against the selected render origin before the
  centralized meter-to-display and f32 conversion

### Requirement: High-precision dynamics with render boundary

The rocket dynamics SHALL be computed in f64 precision, and only converted to f32 render coordinates at the presentation boundary.

#### Scenario: f64 integration

- **WHEN** the rocket state is integrated
- **THEN** the integration operates on f64 (DVec3) values to avoid precision loss at large distances

#### Scenario: Local-origin rendering

- **WHEN** the rocket is rendered far from the solar-system origin
- **THEN** the render transform is computed relative to a local origin rather than the absolute solar position

### Requirement: Launch-site geography maps to body-fixed position

The system SHALL map real launch-site latitude/longitude/altitude (via `LaunchSiteCoordinates`) into planet body-fixed and inertial positions.

#### Scenario: KSC on Earth

- **WHEN** the Kennedy Space Center coordinates are converted to a body-fixed position
- **THEN** the resulting position is consistent with Earth's radius, axial tilt, and rotation

#### Scenario: Round-trip consistency

- **WHEN** a body-fixed position is converted to inertial and back through the same chain
- **THEN** the result matches the original within numerical tolerance

### Requirement: Physical scale is centralized

The mapping between physical meters and visualization units SHALL be defined in one place and reused by all rocket and terrain subsystems.

#### Scenario: Single scale source

- **WHEN** any subsystem maps between meters and display units
- **THEN** it uses the centralized scale definition rather than hardcoded factors

### Requirement: Body orientation has an explicit scientific authority

The system SHALL derive a high-fidelity body's body-fixed orientation from a
versioned orientation authority at the shared epoch. The orientation contract
SHALL identify its inertial frame, body-fixed frame, time scale, pole model, and
prime-meridian convention.

#### Scenario: Body-fixed reference case

- **WHEN** a body orientation is evaluated at a recorded reference epoch
- **THEN** its inertial-to-body-fixed rotation matches the declared reference
  case within the published angular tolerance

#### Scenario: Presentation isolation

- **WHEN** a texture, terrain patch, or rendered globe is oriented
- **THEN** it consumes the authoritative body orientation without becoming a
  source of physical orientation

#### Scenario: Retrograde catalog fallback spin

- **WHEN** a presentation-only body has no kernel orientation and its catalog
  rotation period is negative (retrograde)
- **THEN** the catalog spin fallback rotates in the reversed sense instead of
  freezing, while a zero period stays fixed

### Requirement: Earth geodesy distinguishes ellipsoidal and spherical bodies

The system SHALL use WGS-84 ellipsoidal geodetic conversions for Earth flight,
including documented latitude, longitude, and ellipsoidal-height conventions.
Bodies without an approved ellipsoid SHALL retain an explicitly spherical
geodetic model.

#### Scenario: Earth launch site

- **WHEN** a WGS-84 Earth launch site is converted to Earth-fixed coordinates
- **THEN** its position uses the WGS-84 semi-major axis and flattening rather
  than Earth's catalog mean radius

#### Scenario: Non-Earth body

- **WHEN** a body has no approved ellipsoid
- **THEN** its documented spherical conversion remains available and is not
  presented as ellipsoidal geodesy

### Requirement: Body-fixed presentation samples use the shared orientation at their own epoch

The system SHALL convert historical and predicted ground-track positions through
the authoritative body-fixed rotation at each sample's simulation time. The
catalog spin approximation SHALL be reserved for presentation-only bodies with
no kernel-backed orientation, and SHALL NOT be used for a kernel-backed body's
ground track.

#### Scenario: Historical ground track

- **WHEN** a recorded inertial position is projected onto a kernel-backed body's
  map
- **THEN** the conversion uses the body's kernel orientation carried to the
  record time by the shared rigid-rotation helper

#### Scenario: Predicted ground track

- **WHEN** a future inertial position is projected onto the map
- **THEN** the conversion uses the same kernel orientation carried to the
  prediction time, so its starting longitude agrees with the current marker

#### Scenario: Kernel body without an orientation

- **WHEN** a kernel-backed body has no loaded orientation
- **THEN** the map omits the ground track rather than substituting a catalog
  rotation with an unrelated phase

### Requirement: Long-arc propagation records its inertial frame

A long-arc request SHALL name the inertial axes of its state, and the
acceleration-model contract SHALL receive that frame. The flight prediction and
the external validation runner use different axes, so the frame cannot be
inferred from the request's other fields.

#### Scenario: Flight prediction

- **WHEN** the rocket orbit adapter propagates the planet-centred flight state
- **THEN** the request records `PlanetCenteredSolarInertialReflected`

#### Scenario: External validation

- **WHEN** the validation runner propagates an ICRF reference case
- **THEN** the request records `PlanetCenteredIcrfJ2000`

#### Scenario: Pole-dependent model

- **WHEN** an acceleration model needs the body pole or a perturbing-body
  position
- **THEN** it receives the request's frame and interprets those vectors in it
  rather than assuming ICRF axes

### Requirement: External ecliptic-of-date conversions use sourced IAU models

The system SHALL provide ICRF-to-ecliptic-of-date and inverse conversions based
on the sourced IAU 2006 frame bias, precession, and mean obliquity model and the
IAU 2006/2000A nutation model, for external validation comparisons. These
converters SHALL return standard right-handed ecliptic-of-date axes and SHALL
NOT change the project's fixed J2000 solar-inertial flight convention.

#### Scenario: Mean ecliptic of date reference

- **WHEN** an ICRF direction is converted with the mean-ecliptic-of-date
  converter at a recorded TT Julian date
- **THEN** the result matches the SOFA `iauEcm06` reference matrix within the
  published reference tolerance, and the inverse recovers the ICRF direction

#### Scenario: True ecliptic of date reference

- **WHEN** an ICRF direction is converted with the true-ecliptic-of-date
  converter at a recorded TT Julian date
- **THEN** the result matches SOFA `iauPn06a` composed with true obliquity
  within the published reference tolerance, and the inverse recovers the ICRF
  direction

#### Scenario: Invalid date-frame inputs

- **WHEN** either date-frame converter receives a non-finite direction, date, or
  overflows to a non-finite result
- **THEN** it returns a zero vector rather than propagating NaN or infinity

### Requirement: Invalid conversion inputs fail closed

The system SHALL not propagate non-finite, out-of-range, or zero-geometry
coordinates and orientations through frame conversions.

#### Scenario: Non-finite coordinate and orientation inputs

- **WHEN** geodetic/terrain/inertial/local-tangent conversions, ENU axes, catalog
  spin fallback, or barycentric state subtraction receive non-finite or
  out-of-range coordinates, invalid datum geometry, or corrupt orientations
- **THEN** vector conversions return zero vectors (neutral sample coordinates
  for lat/lon), catalog spin returns a finite unit quaternion, relative-state
  derivation returns `NonFiniteState`, and valid finite conversions are
  unchanged
