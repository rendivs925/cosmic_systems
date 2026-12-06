# Telemetry and contact correctness — 2026-12-02

Scope: the flight-telemetry, conic, blackout and contact-acceleration defects
identified by the 2026-12-02 scientific audit. This is a static/headless gate;
no device frame was captured.

## What changed

| Defect | Fix | Authority |
| --- | --- | --- |
| Pad G-load read 0 g; touchdown contact loads were lost | `integrate_6dof` records the pre-contact velocity; `apply_contact_specific_force` folds the contact velocity change into `SpecificForceAcceleration` after `GroundContact` | `rocket/dynamics.rs`, `rocket/contact/mod.rs`, `rocket/components/mod.rs`, `application/plugins.rs` |
| "Total velocity" was air/ground-relative only | Explicit `inertial_speed_mps`, `ground_speed_mps`, `airspeed_mps`; `velocity_total_mps` retained as ground/air-relative | `rocket/telemetry.rs`, `rocket/components/mod.rs`, `rocket/hud/*` |
| Remaining Δv used one Isp for every stage | `StagedDeltaVInput` sums per-stage Tsiolkovsky terms, including payload, boosters, live inventory and engine limits | `domain/services/rocket_propulsion/delta_v.rs`, `rocket/telemetry.rs` |
| Hyperbolic/parabolic periapsis was the current radius | Conic periapsis `r_p = p/(1+e)` with `p = h²/μ` for every eccentricity | `domain/services/physics_orbital/state_orbits.rs` |
| MSL ignored the local geoid; AGL duplicated radar altitude | `TerrainCollisionState` stores COM AGL and surface orthometric elevation; MSL = AGL + surface elevation; radar remains the bottom point | `rocket/contact/mod.rs`, `rocket/components/mod.rs`, `rocket/telemetry.rs` |
| AoA/sideslip were per-axis force-model angles and returned 0 at zero airspeed | Total flow angle `acos(v_y/|v|)` and documented sideslip; `NaN` when airspeed is undefined | `domain/services/aerodynamics.rs`, `rocket/telemetry.rs`, `rocket/hud/format.rs` |
| Blackout density was hardcoded and `comms_frequency_hz` unused | `n_c = ε₀ m_e (2πf)²/e²`; config field removed | `domain/services/entry_physics.rs`, `rocket/entry.rs`, `entity_components.rs` |
| Throttle showed only the actuated value | `throttle_commanded` added; HUD shows `actual/commanded` | `rocket/components/mod.rs`, `rocket/telemetry.rs`, `rocket/hud/format.rs` |
| `f32` propellant could round small flows away | Propellant inventory, consumption, mass properties and staging migrated to `f64`; `small_mass_flow_drains_a_large_tank_without_f32_rounding` pins 0.01 kg/tick over 400 t | `rocket_propulsion/{engine,mass,staging,delta_v}.rs`, `rocket/components/mod.rs`, `rocket/propulsion.rs`, tests |
| Atmosphere sampled above the mean-radius sphere | `refresh_flight_conditions` now samples ISA altitude above the local sea-level datum using the terrain source's EGM2008 undulation | `rocket/flight_conditions.rs` |
| High-speed contact could tunnel through a ridge | `first_contact_crossing_m` sweeps the previous/current chord at 25 m steps; `resolve_ground_contact` moves the contact point to the first crossing | `domain/services/terrain_collision.rs`, `rocket/contact/mod.rs` |
| Earth J2 was opt-in even though it is the dominant LEO oblateness term | Rocket mode now defaults to `ForceModelTier::EarthJ2`; an explicit CLI tier still overrides it | `application/app_builder.rs` |

HUD labels now distinguish `ALT` (COM AGL), `MSL` (geoid-referenced), `PAD`
(launch-pad plane), `RADAR` (bottom-point AGL), and `ORB` (inertial speed).
`BANK` was documented as a velocity-normal roll; its value was not changed
because the body lateral axis is spawn-defined.

## Validation

Targeted suites, run with the canonical Android environment and
`LD_LIBRARY_PATH` pointing at the NDK sysroot:

| Suite | Result |
| --- | --- |
| `domain::services::rocket_propulsion` | 34 passed |
| `domain::services::aerodynamics` | 26 passed |
| `domain::services::physics_orbital` | 22 passed |
| `domain::services::entry_physics` | 18 passed |
| `rocket::telemetry` | 8 passed; 1 blocked by missing Earth CSDEM |
| `rocket::tests::ground_contact_tests` | 11 passed, including `pad_rest_reads_one_g_specific_force` |
| `rocket::tests::ascent_pipeline_tests` | 10 passed |
| `rocket::guidance` | 61 passed |
| `rocket::orbit` / gravity | 19 passed |
| `rocket::tests::determinism_regression_tests` | 8 passed (ascent baselines unchanged) |
| `rocket::tests::recovery_pipeline_tests` | 4 passed |
| Full library, `--no-fail-fast` | **1298 passed, 21 failed, 2 ignored** |

All 21 full-suite failures are missing terrain/imagery payloads:
`assets/large_files/terrain/earth_etopo2022_30s_ice_surface_cs2048_v3.csdem`
and the associated overview/imagery files. They are dataset gaps, not code
failures.

`cargo clippy --features dem --target aarch64-linux-android --profile android
-- -D warnings` passes. Cargo still reports the pre-existing unused
`async-trait`/`tokio` manifest warnings.

## Not done in this pass

- Aerodynamic coefficients remain Mach-independent (`Cd = 0.3`,
  `Cnα = 1.5/rad`). A sourced table is required before changing trajectories.
- Time-warp backlog, live high-order coast integration, closed-loop ascent
  guidance, mixture ratio/chamber pressure, wall temperature, sensor noise and
  rendezvous remain as recorded in the audit.
