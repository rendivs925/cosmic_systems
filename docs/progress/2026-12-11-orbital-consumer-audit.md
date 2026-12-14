# 2026-12-11 — Orbital consumer audit: conic singularity, open-conic impacts, ground track

Scope: `src/domain/services/physics_orbital/`, the rocket orbit-prediction
adapter, the terrain-map overlay, the reference-frame skill, and the telemetry /
analytic-marker specs.

This pass audited the complete path from ephemeris states through gravity,
flight integration and the trajectory consumers. The authoritative force model
and the fixed-step integrator were found sound; the confirmed defects were in
consumer geometry and singular configurations.

## Confirmed defects fixed

1. **The equatorial element set did not describe its state.**
   At i = 0° or 180° the node `k × h` is zero, so the extractor returned
   RAAN = 0 and argument of periapsis = 0 while still measuring true anomaly
   from the true periapsis. For `e = 0.3`, i = 0°, Ω = 40°, ω = 70°, ν = 20° the
   three angles reconstructed a point **11,083,375 m** from the authoritative
   position. The node is now compared to `|h|` (`n_mag ≤ 1e-10·|h|`); at the
   singularity RAAN is zero and the argument of periapsis is the longitude of
   periapsis about `h` from the fixed reference x-axis. A circular equatorial
   orbit reports its argument of latitude as the true anomaly.

2. **Open conics never reached the surface classifier.**
   `trajectory_reaches_surface` asked `apsis_endpoints_from_state`, which is
   bound-only. A 12 km/s, −60° state at 6,778 km has `e = 1.129` and
   `r_p = 1,949 km < 6,378 km`, but the classifier returned false. The
   long-arc prediction was then selected and drew the conic through the planet.
   `conic_periapsis_radius_m` is now the single `r_p = h²/(μ(1+e))` authority;
   an open conic impacts only while it is still before periapsis (`r·v < 0`),
   because a bound conic always returns.

3. **The terrain-map ground track used the catalog rotation.**
   History and predicted samples were converted with
   `catalog_body_fixed_to_inertial_rotation(planet, mission_elapsed_days)`.
   That rotation has zero phase at mission start, and at J2000 its pole is
   **32.7°** from the kernel pole. The current marker, launch site and impact
   point already used the kernel orientation, so the track was tens of degrees
   away from the elements it was drawn between. Every sample now uses
   `body_fixed_to_planet_inertial_rotation_at` with the authoritative snapshot
   orientation carried to the sample time.

4. **A parabolic state reported a finite garbage semi-major axis.**
   The parabolic class was chosen with an absolute `1e-12 J/kg` threshold. The
   repo's own parabolic test state has `ε = +7.45e-9 J/kg`, so it reported
   `a = −2.675e22 m` instead of infinity. The test is now relative to `μ/r`.

5. **A near-parabolic bound state used a multi-day display step.**
   `0.9999·v_esc` at 400 km has a 8,035-day period; the 512-sample fixed RK4
   then used **15.7-day** chords (0.1 % below escape: 0.5-day chords). An
   `e > 0.99` display arc is now capped to ten local circular periods; ordinary
   LEO, GTO and lunar-transfer arcs are unchanged.

## Hardening in the same pass

6. **Long-arc frame provenance.** `LongArcReferenceFrame` named only
   "planet-centred inertial", so the flight prediction (reflected solar-inertial
   state) and the external validation runner (ICRF state) claimed the same axes.
   The enum now distinguishes `PlanetCenteredIcrfJ2000` from
   `PlanetCenteredSolarInertialReflected`, the request records the frame, and
   `LongArcAccelerationModel::acceleration_mps2` receives it. A two-body model
   is invariant under either orthogonal map, but a future J2 or third-body model
   can now interpret the pole and perturbing position correctly.

7. **Harmonic exterior policy.** `spherical_harmonic_acceleration` had no
   lower-radius guard, although `(a/r)^n` is an exterior expansion. It now
   rejects a state clearly inside the body (`r < 0.9·reference_radius`), while
   still evaluating a legitimate near-surface polar state whose radius is below
   the equatorial reference.

8. **`PredictionPoint::lat_deg/lon_deg` removed.** Those fields were the
   inertial direction interpreted with the terrain pole convention and no
   consumer read them. The ground track uses the body-fixed mapper instead, so
   the latent trap was deleted rather than documented.

9. **`circularize_burn_dv` is a signed tangential speed change.** It used the
   total speed and clamped to zero, so an eccentric state above circular speed
   reported no burn and a large radial component could hide a tangential
   deficit. It now uses `|h|/r` and returns positive/negative.

10. **`LongArc` minimum step clarified.** The field is the error controller's
    retry floor; a checkpoint- or horizon-clipped final segment may be shorter
    because its size is set by the requested output time.

11. **Elapsed SI→TDB documented.** `SimulationTime::scientific_epoch` adds an
    SI duration directly to a TDB coordinate. **Corrected 2026-12-14:** the
    ~3 ms is the bounded periodic TDB−TT amplitude, not a daily accumulating
    error; the `1.55e-8` rate is the derivative of that periodic term. The
    clock now derives TDB from TT through the LSK model.

12. **Production-cadence energy/|h| pin.** A new test integrates one day at the
    real 1/64 s fixed step with the authoritative semi-implicit Euler and bounds
    relative energy drift below 1e-5 and angular-momentum drift below 1e-4.

## J2 trajectory validation

The external suite now carries `earth-j2-leo-six-hours-rk4`: a 7,000 km, 51.6°
orbit propagated for six hours by an independent fixed-step RK4 at 0.5 s, using
the pinned EGM2008 degree-two field and the CSPICE-validated ICRF/J2000 pole
(+Z). The half-step (0.25 s) convergence is 4.0e-6 m position and 4.1e-9 m/s
velocity, so the reference is well inside the 1 m / 1 mm/s budgets. The runner
now evaluates non-two-body propagation with a validation-only acceleration model
built from the same shared gravity primitives in the request's explicit ICRF
frame. The third-body arc is covered by the Earth-Moon-Sun case below.

## Earth-Moon-Sun trajectory validation

`earth-earth-moon-sun-leo-six-hours-rk4` propagates the same 7,000 km, 51.6°
state for six hours with an independent fixed-step RK4 at 2 s. Lunar and solar
perturbing states are JPL Horizons DE441 geometric ICRF vectors relative to the
Earth body centre, sampled every ten minutes and interpolated with cubic
Hermite; the GM values are the pinned `gm_de440.tpc` constants. The
half-step (1 s) convergence is 8.4e-5 m and 8.8e-8 m/s, so the reference can
resolve a 1 m budget. Horizons is queried at generation time, not by the gate;
the checked-in RON holds the resulting states.

Gate result: residual 9.6e-5 m and 1.0e-7 m/s against 1 m / 1 mm/s, which also
validates the runtime's stage-epoch `SpiceEphemeris` third-body evaluation.

## Flight prediction uses the flight force model

The presentation orbit prediction previously integrated a hard-coded two-body
field, so a 400 km, 28.5° arc ignored 0.455°/orbit of J2 node drift (53.8 km).
The acceleration composition is now a single adapter function,
`gravity_orbit::force_model_acceleration`, called by both
`update_rocket_gravity` and the predictor's `SnapshotForceModel`. The predicted
coast therefore integrates the selected tier: point mass, degree-two J2 through
the snapshot pole, or lunar/solar differential terms. If the selected tier's
data is absent, `force_model_data_error` makes the predictor return `None` so it
falls back to patched conics rather than silently integrating a different model.

Limits kept explicit: perturbing-body positions are the start-epoch snapshot the
fixed flight model last sampled, held across the arc; apsis markers remain
osculating two-body values. `j2_long_arc_prediction_differs_from_the_two_body_arc`
pins the separation, `long_arc_model_rejects_a_mismatched_force_tier` pins the
tier contract, and `long_arc_prediction_defers_when_the_selected_force_model_lacks_data`
pins the no-silent-degradation rule. No device or visual frame was produced.

## Info-panel gravity uses the flight GM

The info card computed surface gravity and escape velocity from
`G × catalog_mass`, while flight integrates the DE440 parameter (3.4e-5
relative for Earth). `update_info_card` now passes the snapshot's validated GM
to `build_info_body`, and `body_physics` exposes GM-based functions with the
mass variants delegating to them. The section header says whether the numbers
came from DE440 or the catalog-mass fallback. DE440 Earth GM at the catalog
radius is 9.8202503 m/s² and 11 186.1356 m/s.

## Patched-conic body hierarchy

`GravityBody` previously could not express a parent, so `dominant_body` always
used acceleration dominance even though the Laplace SOI boundary differs by
3.57× for Earth–Sun (2.588e8 m versus 9.246e8 m). A body may now declare
`with_parent(parent_index, orbital_semi_major_m)`: the predictor then assigns
the arc to the smallest declared SOI containing the point, falling back to the
most massive root. Lists without declared parents keep acceleration dominance,
so the single-body flight prediction and existing callers are unchanged.
`sphere_of_influence_radius_from_mu` reuses the same boundary from validated GM
values.

## Runtime evidence

The headless scenario binary runs without a display and was executed after the
acceleration-composition refactor. The default EarthJ2 Papua ascent completed
6,000 and 200,000 fixed steps; the long run ended at 200.7 km altitude,
7.788 km/s and 24,193.641 kg, and the Starbase 6,000-step run completed with
the same vehicle hash. This exercises the flight force model, not the
presentation prediction, and is not a device or visual frame.

## Definition of Done evidence

- Shared conic periapsis used by elements, apsis markers and surface impact.
- Equatorial elements reconstruct prograde and retrograde states in both the
  right-handed and reflected entries.
- Ground track, current marker, launch site and impact point use one body-fixed
  authority.
- Long-arc requests record their inertial axes and pass them to the acceleration
  model.
- Regression tests added for every corrected behavior (listed in the audit
  entry SC-20 … SC-25 and in the test names below).

## Verification

Measured on this host after the changes (version 0.3.42, aarch64 Android
target):

| Check | Result |
| --- | --- |
| `cargo fmt --check` | clean, exit 0 |
| Headless ascents (default EarthJ2) | Papua 6,000 and 200,000 steps plus Starbase 6,000 steps; the 200,000-step run reaches 200.7 km at 7.788 km/s with 24,193.641 kg |
| Android `--lib` build | compiled in 6m 52s after the prediction change |
| Full `--lib` suite | **1451 passed, 7 failed, 1 ignored** (new prediction, GM and SOI tests) |
| `rocket::orbit` | 20 passed |
| `rocket::gravity_orbit` | 8 passed |
| `body_physics` | 6 passed |
| `physics_orbital` | 30 passed |
| `long_arc_propagation` | 13 passed |
| `gravity_harmonics` | 7 passed |
| `trajectory` | 13 passed |
| `rocket_dynamics` one-day cadence | 1 passed |
| `cargo_android.sh clippy --lib` | 0 crate warnings after fixing the two new-code warnings |
| `scripts/validate_ephemeris.sh` | 15 passed, 0 failed, 0 unverified, exit 0 (includes the independent J2 and Earth-Moon-Sun arcs) |

The 7 failures are the same absent-payload terrain tests reported for the
previous tree: `assets/large_files/terrain/` holds
`earth_etopo1_ice_surface_cs2048_v2.csdem`, while `terrain_source::catalog` and
`assets/configs/terrain/earth_datasets_v1.ron` require
`earth_etopo2022_30s_ice_surface_cs2048_v3.csdem`, which is not provisioned.
They are not orbital regressions. The gate binary was rebuilt
after the library changed, so the 15/15 result is for this tree rather than a
stale pre-change artifact.

**Gate build target trap.** `scripts/validate_ephemeris.sh` used to call
`android_cargo build --bin scientific_validation` without `--target` and
`--profile android`, while executing
`target/aarch64-linux-android/android/scientific_validation`. It therefore
rebuilt the host `dev` binary and executed the Linux/Android-profile path from
an older source tree; adding the `IndependentTool` provider made the gate report
an unparseable variant that existed in the source. The script now builds the
exact target/profile it executes.

**Clippy on this host.** `sh scripts/cargo_android.sh clippy --lib` reports zero
crate warnings. Adding `-- -D warnings` makes Cargo re-run the host build script
through the Termux clippy-driver, which then fails with
`Unrecognized option: 'profile'`; that is a host tooling failure before any lint
runs, so the warning count is read from the plain clippy invocation instead.
`clippy --lib --tests` additionally reports five pre-existing test-target
warnings (unnecessary `f64` casts and one `chunks_exact` suggestion) outside the
changed modules; the library and all code added in this pass are clean.

## Remaining

- The flight orbit prediction now integrates the selected force model through the
  same composition as the flight system (`force_model_acceleration`): J2 uses
  the snapshot pole, and lunar/solar terms use the start-epoch snapshot. The
  arc still holds those perturbing-body states fixed across the horizon and the
  apsis markers remain osculating two-body values, so a multi-day arc is a
  display approximation rather than a mission-grade ephemeris.
- The elapsed SI→TDB mapping now derives TDB from TT through the LSK periodic
  model (`epoch_from_tt_julian_date`). **Corrected 2026-12-14:** the earlier
  "~3 ms per day" wording described the periodic term's derivative; the offset
  is bounded by roughly 3 ms and does not accumulate with duration.
- The spherical-harmonic policy rejects the clearly interior region; it does not
  model the topographic surface, so an evaluation between 0.9 R and the local
  terrain radius is still allowed if a vehicle tunnels that deep.
- The long-arc contract carries the frame and the runner evaluates non-two-body
  propagation. External trajectories now cover both J2 and Earth-Moon-Sun:
  `earth-j2-leo-six-hours-rk4` (independent RK4 with the pinned J2 field) and
  `earth-earth-moon-sun-leo-six-hours-rk4` (JPL Horizons DE441 perturbers with
  an independent RK4).
