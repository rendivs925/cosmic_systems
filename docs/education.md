# Education: astronomy, physics and data provenance

Cosmic Systems is meant to teach astronomy, orbital mechanics and spaceflight, so
the rule for any number shown or simulated is: **either it comes from an
authoritative source, or it is labelled as a presentation choice.** This document
records which is which, so a change cannot quietly turn a real value into a
plausible-looking one.

## What is authoritative

| Quantity | Authority | Notes |
|---|---|---|
| Body positions and velocities | SPICE/DE440 kernels via `EphemerisSnapshot` | Barycentric states, ICRF, seconds since J2000. See `solar-ephemeris-authority` skill. |
| Body radii, orientation, pole | SPICE PCK kernels | Used for presentation orientation and body-fixed frames. |
| Planetary constants (mass, µ, radii) | `SolarSystemParameters` derived from DE/IAU values | Single source; see `docs/scientific_solar_system_fidelity.md`. |
| Physical constants (G, AU, c) | `src/domain/value_objects/` | One definition each; never re-typed in a system. |
| Gravity | Inverse-square from the same µ values | One implementation, consumed by every mode. |
| Solar irradiance at 1 AU | Solar constant → luminous power for the point light | `solar_light_luminous_power_lm`, `solar_surface_luminance_nits`. |
| Earth terrain, gravity, climate, landcover | `docs/datasets/earth_*.md` | DEM (ETOPO), EGM2008, albedo, climate, imagery. |
| Rocket propulsion and aero | `src/domain/services/rocket_propulsion/`, `docs/scientific_correctness_audit.md` | Models documented with assumptions and valid ranges; see the `rocket-flight-simulation` skill. |

## What is a presentation choice (and must stay labelled)

- **Night-side fill.** `AmbientLight { brightness: 0.22 }` in
  `src/application/solar_system_startup.rs` is a legibility term, not modelled
  radiance. An airless body's night side is truly black; the fill keeps the
  surface readable for teaching while the Sun still drives the terminator. It is
  applied after the physically scaled irradiance, so it cannot invert day/night.
- **Orbit ribbons.** Path geometry comes from the ephemeris; line width and
  opacity are screen-space presentation.
- **Body scale on the solar map.** Radii and distances use `PhysicalScale`;
  `planet_scale` is 1.0, so no body is exaggerated. If that ever changes, the
  exaggeration is presentation and must never feed physics.
- **Terrain beyond the available DEM.** Procedural detail is deterministic and
  seeded; where a real dataset exists it takes precedence.

## What the info card teaches

`build_info_body` in `src/presentation/ui_helpers.rs` is authored content: mass,
radius, distance, orbit and rotation per body, then prose and three "did you
know" points, then exploration status from `src/presentation/education_data.rs`.
Rules:

- Every numeric physical value in the card must match `PlanetConfig`
  (`src/domain/value_objects/planet_configs.rs`) and `SolarSystemParameters`. If
  they disagree, the config is right and the card is wrong.
- Use SI units with an explicit unit suffix; write large magnitudes as
  `1.989 x 10^30 kg`, not `1989000000000000000000000000000 kg`.
- Distances are mean orbital radius in AU for planets, and orbital radius around
  the parent for moons. Do not mix the two.
- No invented numbers. If a value is unknown, say it is unknown.

## Using the simulator in a lesson

1. **Scale and distance** — Orbits on, zoom out: the solar system is mostly
   empty; bodies are drawn from their real radii, not from their apparent size.
2. **Light and seasons** — select a body, watch the terminator move as it
   rotates; axial tilt comes from `axial_tilt_deg`.
3. **Orbital mechanics** — compare orbital period with radius; Kepler's third law
   falls out of the DE440 ephemeris rather than being asserted.
4. **Phase geometry** — pick an inner planet: the phase you see is the real
   Sun–body–observer geometry, not a texture swap.
5. **Spaceflight** — rocket mode uses the same gravity and ephemeris; ascent,
   staging and reentry are physically simulated, not scripted.

## Adding a new fact or dataset

1. Find the authoritative source (IAU, JPL, NASA, USGS, ESA).
2. Record it in `docs/datasets/<name>_v1.md` with units, epoch, licence and the
   code path that consumes it.
3. Add the value once, in the domain config or value object — never in a system,
   a shader, or the UI.
4. Update the info card to read from that source, not to restate a literal.
5. Add a regression test for the pure calculation, and check that the three
   application modes still start.
