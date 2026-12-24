# 2026-12-24 — Simplified descent helpers use target-relative altitude and supplied gravity

Scope: the domain-only simplified `powered_descent_guidance` and
`suicide_burn_guidance` helpers.

## Defect

- `powered_descent_guidance` used `|position|` (distance from the planet
  center) as altitude above the target, so a vehicle 1 km above a 6,371 km
  body produced a time-to-go of hundreds of thousands of seconds. It also
  compensated gravity with a hard-coded `9.81 m/s²`.
- `suicide_burn_guidance` measured altitude as the straight-line distance to
  the target, counting horizontal offset again on top of the separately
  computed horizontal stopping distance, and could arm for a target above the
  vehicle.

## Fix

- `powered_descent_guidance` now accepts `gravity_accel_mps2` (validated
  finite and non-negative) and measures altitude as
  `(position - target) · up`.
- `suicide_burn_guidance` uses the same target-relative vertical altitude and
  requires positive vertical clearance to arm.
- Regression tests
  `simplified_powered_descent_uses_target_altitude_and_supplied_gravity` and
  `suicide_burn_uses_target_relative_vertical_altitude` cover translation
  invariance, non-Earth gravity, invalid-gravity fail-closed behavior, an
  offset-target burn gate, and a target above the vehicle.
- These simplified helpers are not on the live recovery path; committed flight
  baselines are unchanged.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
targeted SC-73 tests                                   2 passed
full --lib suite                                       1580 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. All
three committed flight baselines passed unchanged. No device frame is claimed.

## Changed files

- `src/domain/services/guidance/landing.rs`
- `src/domain/services/guidance/mod.rs`
- `openspec/specs/descent-guidance/spec.md`
- `docs/scientific_correctness_audit.md`
- `docs/progress/2026-12-24-descent-guidance-target-relative.md`
