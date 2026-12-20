# 2026-12-20 — Non-finite atmosphere samples fail closed in aerodynamics

Scope: audit `domain::services::aerodynamics` and the rocket aerodynamic force
adapters in `src/infrastructure/bevy_adapters/rocket/dynamics.rs` and
`separation.rs`.

## Defect

The force adapters skipped only non-positive/subsonic samples
(`airspeed_mps < 1.0 || density_kg_m3 <= 0.0`). A `NaN` density, airspeed,
dynamic pressure, or air-relative velocity made those comparisons false, so the
sample passed through to the aerodynamic helpers. Those helpers propagated
non-finite values for outputs including `angle_of_attack`,
`angle_of_sideslip`, `aerodynamic_coefficients`, `drag_force_body`,
`lift_force_body`, and `side_force_body`. The resulting NaN force was added to
`ForceAccumulator` and poisoned the authoritative rigid-body state. Stale
`AerodynamicForces::force_body` was also not cleared for an invalid sample, and
spent-stage debris could feed a non-finite sample into its drag path.

## Fix

- Domain aerodynamic helpers now reject non-finite inputs and fail closed to
  zero/`None`: dynamic pressure, Mach, flow angles, folded flow angle,
  base-first weight, flow-blended drag coefficient, coefficient pair, force
  builders, center of pressure, torque, and Max Q tracking. Finite formulas are
  unchanged bit-for-bit.
- `aerodynamic_forces` validates the complete sample (airspeed, density,
  dynamic pressure, velocity vector, and orientation) and clears
  `force_body` without touching Max Q when invalid.
- `aerodynamic_torque` ignores a non-finite cached force or application point.
- `spent_stage_aerodynamics` skips a non-finite atmosphere sample.

## Regression coverage

- Domain `non_finite_aerodynamic_inputs_fail_closed` injects `NaN`, `+∞`, and
  `−∞` into every helper, checks finite overflow to zero and non-finite force
  builders to zero, and confirms finite inputs still produce nonzero drag.
- Adapter `non_finite_flight_conditions_clear_aerodynamic_force_and_preserve_max_q`
  runs `aerodynamic_forces` on six invalid samples with stale cached force and a
  stored Max Q of 123 Pa, asserts every force clears to zero, Max Q stays 123 Pa,
  no force enters the accumulator, and a valid sample still produces nonzero
  force.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
full --lib suite                                       1531 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. All
three committed flight baselines passed unchanged. No device frame is claimed.

## Changed files

- `src/domain/services/aerodynamics.rs` — fail-closed guards on aerodynamic
  helpers and domain regression test.
- `src/infrastructure/bevy_adapters/rocket/dynamics.rs` — invalid-sample
  force/torque guards and adapter regression test.
- `src/infrastructure/bevy_adapters/rocket/separation.rs` — skip non-finite
  spent-stage atmosphere samples.
- `openspec/specs/aerodynamics/spec.md` — non-finite sample scenario.
- `docs/scientific_correctness_audit.md` — SC-51 record.
- `docs/progress/2026-12-20-aerodynamic-nonfinite-inputs.md` — this record.
