# 2026-12-23 — Remaining support helpers fail closed on invalid inputs

Scope: vacuum physics, drone-ship station keeping/prediction, parachute and
retro-propulsion helpers, and sphere-of-influence calculation.

## Defect

`vacuum_physics` clamped raw `f32` inputs before final `min`/`max` operations:
with `NaN`, Rust's `min`/`max` returned the finite bound, so
`lift_force(NaN)` fabricated maximum lift, `zpe_power(NaN, dc)` fabricated the
1250 kW cap, and `vacuum_density(NaN, r)` fabricated maximum density.
`DroneShip` prediction and `StationKeeper::thrust` propagated non-finite
horizon/state/gain/limit inputs, and the station-keeping adapter integrated
corrupt ship state directly. `ParachuteDeploymentState::advance` accepted
non-finite altitude/Mach/speed/timestep and could deploy on negative infinite
descent, poison reef timers, or deploy a disabled canopy at zero altitude.
Retro-propulsion effectiveness and plume gating lacked finite validation, and
the sphere-of-influence helper propagated non-finite/non-positive masses into
`NaN`.

## Fix

- Vacuum physics: lift, ZPE, and polarization gradient return zero on invalid
  inputs; parametric gain, duty synergy, and vacuum density return neutral 1.0.
- Recovery: drone-ship prediction holds a finite current state on invalid
  horizon/state, station-keeping returns zero thrust on invalid state/gain/limit,
  and the adapter skips corrupt ship state.
- Entry physics: parachute deployment requires finite state, positive timestep,
  and valid canopy configuration; invalid input never changes timers; a canopy
  must have positive drag area and full drag coefficient to deploy (so disabled
  configurations cannot trigger at the surface). Retro-propulsion effectiveness
  returns zero and plume gate returns false on invalid inputs.
- Trajectory: sphere-of-influence radius returns zero for non-finite or
  non-positive geometry/masses.
- Finite valid inputs retain their previous values.

## Regression coverage

- `non_finite_vacuum_inputs_fail_closed`
- `non_finite_recovery_support_inputs_fail_closed`
- `station_keeping_skips_corrupt_state_without_poisoning_motion`
- `parachute_and_retro_helpers_fail_closed_on_invalid_inputs`
- `sphere_of_influence_fails_closed_on_invalid_inputs`

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
targeted SC-62 tests                                   5 passed
full --lib suite                                       1560 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. All
three committed flight baselines passed unchanged. No device frame is claimed.

## Changed files

- `src/domain/services/vacuum_physics.rs`
- `src/domain/services/recovery.rs`
- `src/domain/services/entry_physics.rs`
- `src/domain/services/trajectory.rs`
- `src/infrastructure/bevy_adapters/rocket/recovery.rs`
- matching OpenSpec specs and `docs/scientific_correctness_audit.md`
