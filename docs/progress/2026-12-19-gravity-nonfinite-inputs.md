# 2026-12-19 — Gravity acceleration helpers fail closed on non-finite inputs

Scope: audit `src/domain/services/gravity.rs` and
`src/domain/services/gravity_harmonics.rs` against their invalid-input
contracts.

## Defect

`gravitational_acceleration_from_mu` checked `mu` and `r_sq < 1.0`, but a
non-finite position produced `r_sq = NaN`, bypassed the comparison, and
returned `NaN` acceleration. `earth_j2_acceleration` accepted non-finite
positions and pole axes before the finite-output guard, and
`spherical_harmonic_acceleration` entered the full expansion for non-finite
positions. `differential_gravitational_acceleration_from_mu` evaluated two
point-mass terms independently, so one invalid endpoint could leave a partial
nonzero difference instead of failing closed.

## Fix

- `gravitational_acceleration_from_mu` rejects non-finite `mu` or relative
  vector and non-finite `r_sq` before evaluating.
- `earth_j2_acceleration` rejects non-finite `mu`, position, spin axis, or
  derived squared norms, and returns zero unless the final acceleration is
  finite.
- `spherical_harmonic_acceleration` rejects non-finite `mu` or position and
  non-finite `r_sq` before the exterior expansion.
- `differential_gravitational_acceleration_from_mu` validates `mu` and all
  three vector inputs up front.

Regression coverage:

- `non_finite_gravity_inputs_fail_closed` exercises `NaN`/infinite positions,
  body positions, spin axes, and a differential endpoint across point-mass,
  J2, and differential helpers, and checks a valid input still produces a
  finite nonzero acceleration.
- `non_finite_harmonic_inputs_fail_closed` pins zero acceleration for
  `NaN`/infinite positions in the harmonic helper.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
gravity filter                                         45 passed
committed flight baselines                             included in full suite; all three unchanged
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
full --lib suite                                       1515 passed, 7 failed, 1 ignored
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. No
device frame is claimed.

## Changed files

- `src/domain/services/gravity.rs` — finite-input guards and regression test.
- `src/domain/services/gravity_harmonics.rs` — finite-input guard and
  regression test.
- `openspec/specs/gravity/spec.md` — fail-closed scenario.
- `docs/scientific_correctness_audit.md` — SC-37 record.
