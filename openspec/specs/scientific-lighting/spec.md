# scientific-lighting Specification

## Purpose
TBD - created by archiving change scientific-lighting-and-shadows. Update Purpose after archive.
## Requirements
### Requirement: Sunlight direction is the shared ephemeris direction

Celestial and rocket direct lighting SHALL derive the Sun direction from the
same evaluated ephemeris state used for celestial placement in that mode, in
planet-centered inertial axes, and MUST NOT use an independent or animated
light orbit.

#### Scenario: Rocket light matches ephemeris Sun

- **WHEN** rocket-mode sunlight is initialized or updated
- **THEN** the directional light's direction-to-light equals the normalized
  bound-planet-to-Sun vector from the current ephemeris snapshot

#### Scenario: Day/night cycle comes from body rotation

- **WHEN** simulation time advances on the rotating bound planet
- **THEN** the inertial Sun direction is unchanged by the planet's spin and the
  local day/night cycle is produced by body-fixed rotation passing beneath it

### Requirement: Direct sunlight illuminance follows the inverse-square law

Direct solar illuminance SHALL scale with the true planet–Sun distance so that
illuminance equals the reference value only at the calibrated reference
distance and decreases with the inverse square of the actual distance.

#### Scenario: Earth receives the reference illuminance

- **WHEN** the bound planet is at the calibrated reference distance from the Sun
- **THEN** the directional light illuminance equals the reference illuminance

#### Scenario: Outer body is dimmer

- **WHEN** the bound planet is more distant from the Sun than the reference
  distance
- **THEN** the directional light illuminance is reduced by the squared distance
  ratio and is never constant across bodies

### Requirement: Sun disc presentation is angularly correct and horizon-aware

The rendered Sun disc SHALL present the Sun's true angular diameter at the
current planet–Sun distance and SHALL NOT be visible when the Sun is below the
observer's local horizon, other than a bounded refraction allowance.

#### Scenario: Disc size tracks heliocentric distance

- **WHEN** the observer's planet is nearer to or farther from the Sun than the
  reference distance
- **THEN** the rendered solar angular radius is correspondingly larger or
  smaller than the reference angular radius

#### Scenario: Night-side Sun is hidden

- **WHEN** the Sun direction is below the local horizontal for the observer
- **THEN** the Sun disc is not rendered

### Requirement: Night sides are dark except where physically emissive

Only the Sun and bodies with a real night-emission source SHALL emit light; all
other celestial bodies MUST be unlit on their night sides and MUST NOT use
flat self-illumination to remain visible.

#### Scenario: Moon night side is dark

- **WHEN** a moon without a real emission source is viewed on its night side
- **THEN** its material contributes no self-emission and the surface is lit only
  by direct and environment light

#### Scenario: Earth night lights remain

- **WHEN** Earth's night side is viewed
- **THEN** the real night-emission texture is used and no flat albedo-wide
  constant emission is applied

### Requirement: Day/night terminator is geometric

The direct-lighting day/night boundary SHALL occur at the geometric solar
terminator, and any twilight smoothing for non-direct sky or ambient terms
SHALL use explicit solar-altitude bands that do not shift the direct terminator.

#### Scenario: Terminator at zero solar altitude

- **WHEN** a surface point has the Sun exactly on its local horizon
- **THEN** direct illumination is at its geometric transition and not offset by
  a fixed bias

#### Scenario: Twilight is bounded

- **WHEN** the observer is on the dark side within the astronomical twilight
  altitude band
- **THEN** non-direct sky and ambient terms fade according to the defined bands
  and reach their night value beyond the band

### Requirement: Rocket-flight shadows are physically directed and bounded

Rocket flight SHALL render directional shadows cast from the same ephemeris Sun,
with an explicit cascade configuration, and SHALL exclude presentation geometry
that encloses the camera so that no planet-scale shadow artifact is produced.

#### Scenario: Terrain and vehicle cast shadows

- **WHEN** rocket-flight shadows are enabled near the launch surface
- **THEN** terrain and the vehicle cast and receive shadows whose direction is
  consistent with the ephemeris Sun

#### Scenario: Enclosing globe does not self-shadow

- **WHEN** the far-field planet shell and cloud shell surround the camera
- **THEN** they are excluded as shadow casters so they do not darken the scene

### Requirement: Sky is a physically based single-scattering atmosphere

Rocket-flight sky presentation SHALL compute atmospheric single scattering from
the true planet centre, the observer's local vertical, the shared Sun
direction, and per-body atmospheric optics, and MUST NOT rely on a fixed clear
colour as the sky. Aerial perspective for distant terrain SHALL use the same
optics.

#### Scenario: Sky responds to Sun altitude

- **WHEN** the observer's local solar altitude changes from day to night
- **THEN** the rendered sky radiance and colour change consistent with
  Rayleigh, Mie, and ozone scattering rather than a fixed colour

#### Scenario: Vacuum shows stars

- **WHEN** the observer is above the modelled atmosphere
- **THEN** scattering contribution approaches zero and the background stars are
  visible

#### Scenario: Distant terrain recedes through the same atmosphere

- **WHEN** terrain is rendered through a significant air path
- **THEN** its aerial perspective is derived from the same atmospheric optics as
  the sky

### Requirement: Atmospheric optics have one authoritative deterministic source

Per-body scattering parameters SHALL have a single authoritative definition that
is independent of the Bevy renderer and produces identical values for identical
inputs.

#### Scenario: Optics are renderer-independent

- **WHEN** atmospheric optics are evaluated for a body
- **THEN** the parameters are produced without requiring a Bevy asset, window,
  or GPU

### Requirement: HDR exposure and bloom are calibrated to physical illuminance

The camera SHALL use high dynamic range output with an explicit exposure, and
bloom SHALL be thresholded from the calibrated solar luminance rather than an
unrelated constant, so that daylight, night lights, and the solar disc map to
stable display values across modes.

#### Scenario: Solar disc clips, surfaces do not

- **WHEN** a sunlit surface and the solar disc are both in view under the
  calibrated exposure
- **THEN** the disc reaches highlight range while ordinary lit surfaces remain
  within the display range

#### Scenario: Night remains readable

- **WHEN** the observer is on the night side
- **THEN** night lights remain visible and the scene is not raised by an
  unrelated ambient floor

### Requirement: Sky includes a bounded diffuse multiple-scattering fill

Rocket-flight sky presentation SHALL augment the single-scattered radiance with a
bounded diffuse multiple-scattering approximation. The approximation SHALL be a
convex, luminance-preserving mix of the computed radiance toward its luminance,
with a strength `k` in `[0, k_max]` where `k_max < 1`. It MUST NOT add net
luminance, MUST NOT produce negative radiance, and MUST be zero for an airless
body or a ray that misses the atmosphere. An observer above the atmosphere
whose ray crosses it still receives the fill on that ray.

The fill strength SHALL grow with observer altitude, because the local
single-scattered source falls faster than the diffuse field below it, and SHALL
saturate at `k_max`. The same shared radiance function SHALL serve the sky dome,
the sea's mirror reflection and the cloud haze.

#### Scenario: Horizon desaturates toward pale blue-white

- **WHEN** the observer looks at the +2° horizon from 10, 30 or 70 km in daylight
- **THEN** the rendered hue is less saturated than the single-scattering result
  and trends toward pale blue-white rather than tan, pink or teal

#### Scenario: Limb luminance profile is unchanged

- **WHEN** the 24–32 km limb luminance profile is measured before and after the
  fill
- **THEN** its e-folding stays within 8 ± 1 km, because the fill is
  luminance-preserving and adds no samples to the march

#### Scenario: Vacuum and airless bodies are untouched

- **WHEN** the body has no atmosphere, or a ray misses the atmosphere entirely
- **THEN** the fill is zero and the sky is the single-scattering/vacuum result

#### Scenario: Energy bound holds

- **WHEN** the fill is applied to any non-negative radiance with a strength in
  `[0, k_max]`
- **THEN** the output is non-negative, its luminance equals the input's, and it
  lies on the convex segment between the input and its luminance-equivalent
  gray, so no channel overshoots

#### Scenario: Reflected sky and haze match the dome

- **WHEN** the sea reflects the sky or cloud haze replaces a limb cloud's light
- **THEN** they evaluate the same filled radiance function as the dome, so the
  reflected and hazed colours cannot diverge

### Requirement: Exterior atmosphere shells composite continuously

Solar-map atmosphere SHALL be rendered as a shell at the true top-of-atmosphere
radius and SHALL keep exactly one shell wall in the composite from every camera
position. The shell MUST remain visible when the camera crosses the
top-of-atmosphere radius, MUST NOT blend the same integral twice from outside,
and its uniform MUST be built from the same-frame body pose that the planet is
drawn with. A camera-relative solar map rebases every frame, so a shell built
from a previous-frame transform would shift relative to the planet.

#### Scenario: Camera crosses the top of atmosphere

- **WHEN** the camera moves from outside a body's atmosphere to inside it
- **THEN** the shell continues to shade the view instead of disappearing, and
  the integral is applied once

#### Scenario: Camera-relative rebase

- **WHEN** the solar-map render origin moves under a free-flight camera
- **THEN** the shell's planet centre and the planet's rendered position agree in
  the same frame

### Requirement: Presentation uniforms are rewritten only when they change

Atmosphere, sky, cloud and water presentation SHALL compare the frame's values
with the material's current values and SHALL NOT write a uniform whose content is
already current. A write marks the asset changed and re-extracts it on the render
thread; a stationary or paused scene must not pay that cost.

#### Scenario: Stationary inspection

- **WHEN** the selected body and the Sun are unchanged between frames
- **THEN** the atmosphere shell and sky materials are not re-extracted

#### Scenario: Paused simulation

- **WHEN** the simulation is paused
- **THEN** the water phase and cloud sample budget do not advance or change
