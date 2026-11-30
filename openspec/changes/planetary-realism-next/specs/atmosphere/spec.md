## ADDED Requirements

### Requirement: Solar-map bodies render an exterior scattering shell

Every solar-map body with modelled atmospheric optics SHALL render a scattering
shell shaded by the same single-scattering integral as the rocket sky, evaluated
for an observer outside the atmosphere. The shell's geometry, radii, scale
heights and scattering coefficients SHALL be expressed in the body's real
proportions, and the shell MUST NOT exaggerate its thickness for visibility.

The shell SHALL attenuate the body behind it by the computed transmittance and
add only the in-scattered radiance. It MUST NOT add a second surface-bounce term
for the planet it surrounds, because that surface is already rendered as the
body itself.

#### Scenario: Earth shows a blue limb from outside

- **WHEN** the system camera views Earth from outside its atmosphere in daylight
- **THEN** the limb is brighter and bluer than the disc edge, and the disc is
  attenuated by the air in front of it rather than uniformly brightened

#### Scenario: Night side has no shell glow

- **WHEN** the viewed region of a body is in its own night
- **THEN** the shell contributes no in-scattered sunlight there, so the
  terminator still follows the ephemeris Sun

#### Scenario: Airless bodies have no shell

- **WHEN** a body has no modelled atmospheric optics
- **THEN** no shell is spawned and the body renders exactly as before

#### Scenario: Proportions are physical

- **WHEN** a shell's top radius is compared with the body radius
- **THEN** the ratio equals the modelled atmosphere thickness over the body
  radius; the shell is not scaled up to make it easier to see

### Requirement: Atmospheric optics exist per catalog body

The system SHALL provide atmospheric optics for each catalog body that has a
modelled atmosphere, derived from that body's published surface radius,
composition, scale height and opacity, and SHALL document the source values in
the constructor. Bodies without a modelled atmosphere SHALL return `None`.

#### Scenario: Different bodies scatter differently

- **WHEN** the optics of Earth, Mars, Venus, Titan and a gas giant are compared
- **THEN** their scale heights, scattering coefficients and layer thicknesses
  differ consistently with their real atmospheres rather than sharing one set

#### Scenario: Unknown body is vacuum

- **WHEN** optics are requested for a body with no modelled atmosphere
- **THEN** the result is `None` and no scattering is invented for it
