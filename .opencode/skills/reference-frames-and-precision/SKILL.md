---
name: reference-frames-and-precision
description: Use when changing coordinates, units, SPICE/DE ephemeris frames, planet rotation, launch-site mapping, camera-relative rendering, orbital state, terrain positions, or f64/f32 boundaries in Cosmic Systems.
---

# Reference Frames And Precision

Use this skill for every change that crosses coordinate systems or converts
between simulation and rendering precision.

## Single Authority

`src/domain/services/reference_frames.rs` is the one authoritative physical
conversion module. The solar ephemeris owns body states; this module owns the
f64/SI conversions between those states and local flight frames. Read both
before writing coordinate maths. Reuse:

- geodetic <-> planet body-fixed conversions;
- body-fixed <-> planet-centered inertial rotations;
- local ENU tangent frames;
- planet-centered inertial <-> solar-inertial conversions.

`src/infrastructure/bevy_adapters/physical_scale.rs` owns the solar-map display
scale, and `planet_systems.rs` applies it to f32 display conversion.
`PhysicalScale`, `RenderOrigin`, and rocket camera/planet adapters own the wider
simulation-to-presentation boundary. Do not create parallel coordinate helpers
or a second floating-origin implementation.

## Defined Frames

```text
solar-system barycentric:   ICRF/J2000, Solar System Barycenter, f64 SI
heliocentric display:       derived presentation frame, display units only
planet-centered inertial:   planet origin, axes of the project solar-inertial
                            frame (the reflected image of ICRF/J2000), f64 SI
planet body-fixed:          rotating planet coordinates, real meters, f64
local tangent:              East-North-Up at geodetic reference, real meters
rocket body:                rocket-local orientation, DQuat
render:                     camera-relative Bevy Vec3/Transform only
```

- Terrain body-fixed axes are +Y north, +X longitude 0, +Z longitude +90 degrees.
  The kernel `BodyOrientation` is the only authority for body-fixed <-> inertial
  conversion. The catalog `Rz(tilt)·Ry(spin)` rotation is a legacy presentation
  fallback for bodies with no kernel orientation; it is not the Earth-fixed
  frame and its phase is zero at every mission start, so never use it for a
  kernel-backed body's ground track.
- Textured globes must use `terrain_frame_uv_sphere_mesh` from
  `bevy_adapters/rendering/meshes.rs`. Bevy's built-in UV sphere is Z-up and
  has the opposite longitude parity; rotating it by the body orientation
  produces a rotated, mirrored texture. The terrain-frame mesh is Y-up,
  east-positive, and matches the cube-sphere UVs.
- Measured Earth DEM heights are WGS-84 ellipsoidal. `DemTerrainSource` adds
  `wgs84_mean_sphere_offset_m(lat)` so `catalog_mean_radius + height_m` is the
  ellipsoid surface; `sea_level_height_m` receives the same shift, preserving
  orthometric relief. `TerrainSource::radial_datum_offset_m` exposes the shift.
  Do not pass a runtime terrain altitude directly to the pure geodetic
  conversion as if it were an ellipsoidal height.
- `enu_basis` is one formula whose meaning follows the latitude convention:
  terrain-radial (geocentric) latitude gives the radial terrain ENU frame and
  is what a body-fixed pad heading on the radial terrain model must use
  (convert a WGS-84 site through `geodetic_to_terrain_lat_lon` first);
  reference-ellipsoid geodetic latitude gives the ellipsoid-normal geodetic
  ENU frame, which is what `body_fixed_to_local_tangent` uses. On WGS-84 the
  ellipsoid normal and the geocentric radial of the same point differ by up to
  ~0.19° near 45°; never mix the two conventions for one point.
- `inertial_equatorial_reference_x_axis` must never fall back to a rotating
  body-fixed axis; the fallback projects the next ICRF cardinal direction so
  RAAN stays inertial.
- `geodetic_datum` selects WGS-84 for Earth, a catalog `Planet.ellipsoid` when
  present (Mercury, the Moon, Mars, Jupiter, Saturn, Uranus, Neptune use NASA
  NSSDC fact-sheet equatorial radius and flattening), and a spherical model
  otherwise (Venus and unsourced moons). The `GeodeticDatum::Ellipsoid` /
  `*_in_datum` path exists for sourced parameters; never invent them. A
  non-Earth body whose terrain is mean-radius-backed must add the same
  ellipsoid offset to its DEM so the mounted surface stays on the ellipsoid.
- Terrain heights and runtime launch sites are radial mean-sphere offsets:
  use `terrain_site_to_body_fixed` (or `terrain_lat_lon_to_body_fixed` times
  the terrain radius in ad-hoc contact code), never
  `geodetic_to_body_fixed(site_at_terrain_altitude).normalize()`. The pure
  geodetic conversion follows the ellipsoid normal and is for ellipsoidal
  heights; the two placements differ horizontally with altitude (up to ~33 m
  at 10 km on WGS-84 near 45° geodetic latitude).
- `icrf_j2000_to_solar_inertial` uses the fixed IAU 1976 J2000 mean obliquity
  (84381.448 arcsec) and no frame bias, precession or nutation. Treat it as a
  fixed J2000 mean-ecliptic convention, not the true ecliptic of date.
  External mean-of-date or true-of-date comparisons use
  `icrf_to_mean_ecliptic_of_date` / `icrf_to_true_ecliptic_of_date` (or their
  inverses), which wrap SOFA IAU 2006/2000A `ecm06` / `pn06a` models; do not
  change the flight mapping to apply date-frame terms.
- The solar-inertial frame is an improper reflection of ICRF. A standard
  right-handed Bevy camera renders a mirrored image, so presentation corrects
  it once at the render boundary: `rendering::display_flip` reflects every
  Core3d view horizontally after tonemapping and before UI compositing and
  upscaling; Core2d UI is untouched. Never change physics, mesh winding,
  culling, or individual objects to compensate. Screen-space raycasts and
  horizontal camera/control inputs must use the displayed reflected frame:
  mirror cursor x about the camera viewport before `viewport_to_world`, and
  keep mouse/touch orbit, strafe and yaw/roll signs tested against the
  displayed screen. Device visual/interaction verification is still required.
- A SPICE/DE state is barycentric ICRF/J2000 at TDB. Do not relabel it as
  heliocentric or use display units as an intermediary.
- Heliocentric positions, planet-centered states, and render positions are
  derived from authoritative barycentric states; they are never separate state
  authorities.
- The meter/display conversion flows exclusively through `PhysicalScale`.

## Precision Rules

- Use `f64`, `DVec3`, and `DQuat` for planetary/rocket domain coordinates,
  velocities, orientations, distances, radii, and physical calculations.
- Use `Vec3`/`Transform` only after camera-relative conversion at the render boundary.
- Never derive physics from a rendered transform or absolute `f32` solar position.
- Never silently mix kilometers, meters, solar display units, degrees, radians,
  real time, and simulation time. Name values with units.
- `LaunchSiteCoordinates` latitude, longitude and altitude are f64. Keep them
  f64 through conversion; do not round a site record to f32. Its altitude for a
  runtime site is a terrain-datum radial offset: use
  `terrain_site_to_body_fixed`, not the pure ellipsoidal `geodetic_to_body_fixed`.
  `body_fixed_to_geodetic` returns `Result` and rejects the planetary centre.
- `SimulationTime::sim_time_s` is elapsed TT seconds. Derive the TDB coordinate
  through `LeapSecondTable::epoch_from_tt_julian_date` (LSK `DELTET` model);
  never add the duration directly to a TDB Julian date. TDB−TT is a bounded
  periodic offset (~3 ms), not a cumulative drift.
- Normalize directions only where required and guard zero/non-finite vectors.
- Document each newly introduced frame's origin, axes, handedness, units, epoch,
  and owning module before implementation.

## Conversion Discipline

1. Identify source frame, destination frame, units, and simulation epoch.
2. For ephemeris inputs, record the NAIF body IDs, kernel frame, center, and
   TDB epoch before converting.
3. Use the existing domain converter for physical frames. Extend it with a
   tested pure function only for a new physical conversion; display conversion
   belongs in the existing infrastructure adapter.
4. Convert position and velocity separately where rotating frames are involved.
5. Apply body rotation/surface velocity consistently for launch, atmosphere, and contact.
6. Convert to render coordinates only after authoritative physics is complete.

Do not use latitude/longitude as a generic world topology. They are geodetic
representations at the body-fixed boundary. Terrain uses cube-sphere direction;
use the existing mapping between them.

## Frame-Specific Guidance

- Integrate rocket motion in planet-centered inertial coordinates before any
  body-fixed/terrain conversion. Do not introduce fictitious forces accidentally.
- `RocketDynamicsState.position_m`/`velocity_mps` are the assembly geometric
  origin, not the center of mass. `center_of_mass_m` is in the body frame;
  torque accumulators and contact impulse lever arms are about the COM. When
  applying an inertial impulse at a contact point, pass
  `contact_offset_from_origin − orientation * center_of_mass_m`, and update the
  origin velocity by `J/m − Δω_world × (orientation * center_of_mass_m)`.
- The authoritative fixed step is
  `RocketDynamicsState::integrate_rigid_body`: it integrates translation at
  the COM (`v_C += F/m·dt`, `r_C += v_C·dt`) and rotation as before, then
  converts back to the geometric origin with `r_O = r_C − R·c` and
  `v_O = v_C − ω_world × (R·c)` (written incrementally to avoid planet-scale
  cancellation). Do not split the authoritative step into
  `integrate_translation` + `integrate_rotation` for a non-zero COM offset;
  the separate helpers are component operations only.
- Use body-fixed coordinates for rotating launch pads and terrain sampling.
- Subtract `surface_velocity_in_planet_inertial` for atmosphere-relative or
  terrain-relative velocity, where applicable.
- Use ENU for local launch/landing/control interpretation, not as an unlabelled
  substitute for global inertial state.
- Rocket visual planets are presentation proxies evaluated at simulation time;
  neither shared solar-map transforms nor proxy meshes are ephemeris authority.
- `EphemerisSnapshot` supplies complete same-epoch DE440/PCK states and
  orientations. Derive solar-inertial presentation state through its existing
  adapters; do not restore analytic heliocentric presentation consumers.
- The ICRF/J2000 to solar-inertial map is improper. Flight orbital elements must
  use `orbital_elements_from_state_in_reflected_frame` with
  `planet_inertial_rotation_axis` and
  `inertial_equatorial_reference_x_axis`. Do not use the rotating
  `planet_equatorial_reference_x_axis` as an inertial RAAN origin: it drifts at
  the planet's spin rate. A consumer that reconstructs an orbit from elements
  must also retain the reference normal and x-axis; reconstructing about world
  `+Z` is wrong in the reflected frame.
- A `LongArcPropagationRequest` names its inertial frame. Flight prediction uses
  `PlanetCenteredSolarInertialReflected`; the external validation runner uses
  `PlanetCenteredIcrfJ2000`. An acceleration model that needs a body pole or a
  perturbing-body position must use the frame it receives, not assume ICRF.

## Tests

Add pure regression tests in `src/domain/services/reference_frames.rs` for
every new physical conversion. Test Bevy/display conversion at its
infrastructure boundary:

- forward/backward round trip within tolerance;
- expected axis direction and rotation at a known epoch;
- geodetic launch-site consistency;
- velocity correctness for a rotating surface;
- precision boundary at solar-scale distances;
- barycentric-to-heliocentric and barycentric-to-planet-centered position and
  velocity subtraction at a recorded TDB epoch;
- finite values and no f64-to-f32 loss before camera-relative rebasing;
- finite values and valid normalized orientation/directions.

Run the relevant terrain, rocket contact, rocket camera, and orbital tests after
any frame change. Coordinate bugs are cross-cutting regressions, so also run the
full suite and all three application modes.

Reject hidden unit conversion, duplicated rotation formulae, direct f64-to-f32
world placement without rebasing, using render state as truth, and untested
changes to frame conventions.
