## ADDED Requirements

### Requirement: Shadow availability is a platform capability, not a blanket disable

Directional shadow rendering SHALL be enabled wherever the render pipeline
accepts it, including Android, with a cascade configuration bounded for the
platform. A platform MUST NOT disable shadows unconditionally when the reason is
a historical driver defect that the current pipeline may not exhibit.

The active shadow configuration and the number of shadow-casting lights SHALL
be reported in the startup diagnostics.

#### Scenario: Mobile renders bounded cascades

- **WHEN** rocket mode starts on Android
- **THEN** the ephemeris directional light casts shadows using a reduced cascade
  configuration, and the diagnostics report at least one shadow caster

#### Scenario: Desktop configuration is unchanged

- **WHEN** rocket mode starts on desktop
- **THEN** the four-cascade configuration is used exactly as before

#### Scenario: Rejection does not break the frame

- **WHEN** the shadow pipeline is rejected at runtime
- **THEN** the renderer logs the rejection once and continues without shadows
  instead of failing or crashing the frame

### Requirement: Atmosphere shells are lit by the shared optics

An exterior atmosphere shell SHALL derive its scattering from the shared
atmospheric optics and the shared ephemeris Sun, in the same radiometric scale
as the painted body, and MUST NOT introduce an independent light direction,
colour or intensity.

#### Scenario: Shell and body agree on the terminator

- **WHEN** a shelled body rotates through its terminator
- **THEN** the shell's lit side and the body's lit side end at the same solar
  incidence angle

#### Scenario: Distance dimming is shared

- **WHEN** a body is farther from the Sun
- **THEN** both its direct illuminance and its shell's in-scattered radiance fall
  with the same inverse-square factor
