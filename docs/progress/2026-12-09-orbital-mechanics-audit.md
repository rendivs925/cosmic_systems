# 2026-12-09 — Orbital mechanics audit and element-frame correction

Scope: `src/domain/services/physics_orbital/`,
`src/domain/services/long_arc_propagation/`,
`src/domain/services/guidance/transfer.rs`,
`src/domain/services/trajectory.rs`,
`src/domain/services/reference_frames.rs`,
`src/domain/services/body_physics.rs`, `src/presentation/ui_helpers.rs`, and the
rocket orbital-element / prediction adapters.

## Confirmed defects fixed

1. **Bi-elliptic transfer duration was 29 % short.**
   `bielliptic_transfer` used `π·sqrt((a1³ + a2³)/μ)`. A bi-elliptic transfer is
   two half-ellipses, so the duration is
   `π·sqrt(a1³/μ) + π·sqrt(a2³/μ)`. For `r1 = 7,000 km`, `r2 = 100,000 km`,
   `rb = 500,000 km`, `μ = 3.986e14 m³/s²`, the code returned
   `1,035,326.7 s` instead of `1,452,750.7 s`.

2. **Open-conic mean anomaly was true anomaly.**
   For `e >= 1`, `orbital_elements_from_state_in_reference_frame` returned
   `true_anomaly` as `mean_anomaly_rad`. Hyperbolic motion now uses
   `M = e·sinh(H) − H` with
   `tanh(H/2) = sqrt((e−1)/(e+1))·tan(ν/2)`; parabolic motion uses Barker's
   time-like anomaly `D + D³/3`, `D = tan(ν/2)`. At `e = 2`, `ν = 60°` the old
   value was `1.047197551 rad` instead of `0.806852819 rad` (+0.240 rad).

3. **Lowering transfers never left `Departure`.**
   `transfer_burn_phase` tested apoapsis for both directions. A retrograde burn
   from a circular orbit makes the current radius the transfer apoapsis, so the
   departure ends when **periapsis** reaches the target. The function now takes
   `periapsis_m` and uses `periapsis_m <= target_radius_m * 1.001` when
   lowering. The rocket `Transfer` branch passes `orbital.periapsis_m`.

4. **RAAN and argument of periapsis were not standard inertial elements.**
   The ICRF/J2000 to solar-inertial map has determinant −1, so `r × v` is the
   negative of the physical angular momentum. The old `normal × h` therefore
   produced the physical descending node, and the phase origin was the rotating
   body-fixed prime meridian. Two changes:
   - `orbital_elements_from_state_in_reflected_frame` flips the node back with
     `h × normal`, while keeping the cross-product inclination and true-anomaly
     sense.
   - `inertial_equatorial_reference_x_axis` projects ICRF/J2000 `+X` onto the
     plane normal to the physical rotation axis. It does not rotate with the
     body.
   `update_orbital_elements` now stores the reflected-frame elements and the
   reference basis in `OrbitalElements`.

5. **Debug trajectory applied ω twice and used world +Z.**
   `debug/trajectory.rs` rotated the perifocal state by ω and then applied the
   perifocal-to-inertial matrix that already contains ω. It also reconstructed
   about world +Z rather than the element reference normal. The sampler now uses
   the perifocal coordinates once and maps them through
   `(reference_x, normal × reference_x, −normal)`, the reflected image of the
   element basis.

6. **Patched-conics surface stop measured from the common origin.**
   `predict_patched_conics_until_radius` compared `r.length()` with the stop
   radius. It now compares `(r − bodies[current_body].position_m).length()`.
   The current single-body caller was unaffected; the multi-body API was not.

7. **Orbit prediction recorded a false start epoch.**
   `predicted_two_body_long_arc` always built a `TdbEpoch::j2000()` request.
   Two-body geometry is epoch-independent, but provenance and checkpoint epochs
   were wrong. The function now takes the authoritative `start_epoch`, and the
   orbit cache supplies `SimulationTime::tdb_epoch()`.

8. **Hyperbolic ascent never triggered the apoapsis cutoff.**
   `apoapsis_reached` required `apoapsis_m.is_finite()`. For `e >= 1` the
   apoapsis is infinite, so an over-powered ascent could keep burning. The
   predicate now treats `eccentricity >= 1.0` as already past the target
   apoapsis.

9. **Duplicate gravitational constant.**
   `body_physics` defined a second `6.67430e-11`. It now re-exports the single
   definition from `gravity.rs`.

10. **A selected force model could silently degrade.**
    `EarthHarmonics` without the package, or `EarthJ2` without the J2 model or
    orientation, used point mass while telemetry reported the selected tier.
    `force_model_data_error` plus the rocket-mode startup gate now stop startup
    with the missing dataset named. The default Earth-J2 and Planet-Sun paths
    load their required data.

## Regression tests added

- `bielliptic_ratio_boundary_and_budget` now checks the independent
  `1,452,750.700852619 s` half-period sum.
- `hyperbolic_mean_anomaly_uses_the_hyperbolic_anomaly`
- `parabolic_mean_anomaly_uses_barkers_equation`
- `hyperbolic_mean_anomaly_is_signed_before_periapsis`
- `reflected_elements_recover_standard_inertial_angles`
- `inertial_equatorial_reference_axis_does_not_rotate_with_the_body`
- `telemetry_elements_use_the_fixed_inertial_phase_origin`
- `sampled_orbit_uses_the_element_reference_frame`
- `surface_stop_radius_is_measured_from_the_central_body`
- `force_model_validation_reports_missing_required_data`
- `transfer_phase_classification_walks_burn_coast_burn` now covers lowering.
- `osculating_elements_round_trip_through_state_reconstruction` rebuilds the
  state from extracted elements for `e = 0.5`, `0.9` and `2.0` at non-trivial
  inclination, RAAN and argument of periapsis.
- `high_eccentricity_two_body_coast_matches_the_closed_form_kepler_state`
- `hyperbolic_two_body_coast_matches_the_closed_form_kepler_state`
- `parabolic_two_body_coast_matches_barkers_closed_form_solution`
- `periapsis_passage_matches_the_closed_form_kepler_state` integrates through
  the 7000 km periapsis of an `e = 0.9` orbit, the fastest part of the conic.
  These compare DOP853 against an independent closed-form Kepler/Barker
  propagation, not against a stricter run of the same integrator.

The versioned reference set now also carries four CSPICE `conics` cases
generated by `scripts/scientific_validation/generate_spiceypy_reference_cases.py`:

- `earth-two-body-high-eccentricity-cspice` (`e = 0.9`, 6 h)
- `earth-two-body-hyperbolic-cspice` (`e = 2.0`, 4 h)
- `earth-two-body-parabolic-cspice` (`e = 1.0`, 2 h)
- `earth-two-body-periapsis-passage-cspice` (`e = 0.9`, through periapsis)

All four sit at or below `1.5e-6 m` position residual and `1e-10 m/s` velocity
residual against the 1 m / 1 mm/s budgets.

The runner now also evaluates the non-two-body acceleration tiers instead of
marking them unverified. Three CSPICE cases cover:

- `earth-j2-7000km-cspice`
- `earth-moon-sun-7000km-cspice`
- `planet-sun-7000km-cspice`

The runner builds the same-epoch Moon and Sun states through
`ScientificStateAuthority`, derives the IAU pole from the orientation
quaternion, and applies the shared `gravity` primitives. All three residuals are
at or below `1.8e-15 m/s²` against the `1e-11 m/s²` budget. This validates the
force-model state and GM usage, not a multi-body trajectory; the runner still
propagates only two-body cases.

## Verification

Ran on this checkout with the pinned kernels present:

```text
cargo fmt --check
cargo check --features dem
cargo test --lib --features dem physics_orbital
cargo test --lib --features dem long_arc_propagation
cargo test --lib --features dem reference_frames
cargo test --lib --features dem guidance::
cargo test --lib --features dem trajectory::
cargo test --lib --features dem gravity_orbit
cargo test --lib --features dem rocket::orbit
cargo test --lib --features dem rocket::debug::trajectory
cargo test --lib --features dem
cargo run --bin scientific_validation
```

- Physics-orbital: 27 passed.
- Long-arc propagation: 12 passed.
- Reference frames: 22 passed.
- Guidance: 58 passed.
- Trajectory: 9 passed.
- Gravity/orbit adapter: 8 passed.
- Rocket orbit prediction: 13 passed.
- Debug trajectory: 1 passed.
- Full library suite: 1434 passed, 2 failed, 2 ignored.
- Scientific validation: 13 passed, 0 failed, 0 unverified.

The two full-suite failures are the pre-existing, unrelated terrain and
headless deck-landing tests:

- `terrain::streaming::tests::papua_prelaunch_selects_and_requests_scatter_lods`
- `application::headless_scenario::tests::committed_deck_landing_reproduces_its_verified_touchdown`
  (records a 25.4 m/s water impact and therefore a crash)

`cargo clippy --features dem -- -D warnings` is still blocked by the
pre-existing unused `mut`/`vegetation` binding at
`src/infrastructure/bevy_adapters/terrain/render.rs:2178`.

## Remaining, not changed

- Patched conics still select the central body by instantaneous acceleration
  dominance, not the Laplace `a·(m/M)^(2/5)` SOI. For Earth–Sun the two
  boundaries differ by 3.57×. The module and `dominant_body` docs now state this
  explicitly; `sphere_of_influence_radius` remains available for callers with
  parent/body masses. The current rocket prediction uses one body at the origin,
  so flight display is unaffected.
- Display helpers in `body_physics` still derive `g` and escape speed from
  `G × catalog_mass`; flight uses DE440 GM. Earth differs by 3.4e-5 relative,
  far below the two-decimal panel precision. The panel header and the
  `body_physics` docs now label the values as catalog-mass approximations so the
  basis is visible instead of implied.
- The versioned runner now has external CSPICE two-body references for high
  eccentricity, hyperbolic, parabolic and periapsis-passage conics, and external
  acceleration cases for J2, Earth-Moon-Sun and planet-Sun. It still propagates
  only two-body force models; there is no external J2 or third-body trajectory
  export. Producing one needs an independent numerical propagator with the same
  force model, which the CSPICE script does not implement.
- The deck-landing failure was bisected to the `0.3.42` release commit
  `ae178f7`, specifically the `refresh_flight_conditions` change that measures
  altitude above the EGM2008 sea-level geoid instead of the mean-radius sphere.
  Reverting only that datum makes the pinned landing pass again
  (`625.55 kg` left, `1.338 m/s`). With the corrected datum the same flight
  reaches powered descent `2.5 m/s` faster, exhausts the recovery-stage
  propellant during the lateral divert, and splashes down `90 m` short at
  `25.4 m/s`.
- Terminal-guidance experiments did not produce a landable profile. Moving the
  drone-ship deck to the local geoid and raising
  `TERMINAL_MIN_DESCENT_RATE_MPS` from 10 to 20 m/s gives a soft vertical
  touchdown (`1.50 m/s`, `388 kg` left) but still a `152 m` lateral miss. A
  target-velocity divert law made the miss worse (`37.3 m/s` impact), and a
  pure retrograde divert overshoots the deck laterally (`39 m` error at
  ignition to `178 m` at terminal handover). A lateral stopping-distance
  ignition condition, which commits before the predicted lateral overshoot,
  cuts the miss to `49-63 m`; the earlier commitment then exhausts the
  propellant and the stage free-falls at `17-43 m/s`. The best combination
  (geoid deck, 20 m/s terminal floor, 1.25 lateral ignition margin) still
  splashes `55 m` short at `23.8 m/s`. A 30 m/s floor reaches `6.98 m/s`
  vertical but still lands `62 m` short with `0 kg` left. Moving the entry-burn
  cutoff from 55 km to 58 km to save propellant made the arrival worse
  (`70.9 m/s`). The missing capability is entry downrange control:
  `reentry_bank_angle_enhanced` applies at most `±5°` from a `1e6 m`
  normalization, while the vehicle reaches powered descent about `3.3 km`
  downrange and the terminal lateral loop cannot close that in the remaining
  altitude. The entry attitude command aligns body `+Y` with the local
  vertical, so the bank angle rotates the horizontal normal force: it steers
  crossrange, not downrange. Adjusting bank magnitude cannot change range in
  this attitude model, which is why the existing downrange term is ineffective.
  A correct fix needs an angle-of-attack or pitch schedule that produces
  vertical lift, coupled to a divert controller; all guidance experiments were
  reverted rather than committed.
- Runtime/device verification was not possible here: no Android device is
  attached and no display is used for this audit.
