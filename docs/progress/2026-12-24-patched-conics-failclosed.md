# 2026-12-24 — Patched-conics prediction fails closed without panicking

Scope: `domain::services::trajectory` patched-conic input validation and
dominant-body selection.

## Defect

The infallible `predict_patched_conics` path asserted on empty bodies/zero step
and propagated non-finite horizon/state/body properties into prediction points;
`validate_patched_conics_inputs` checked only initial state finiteness, not body
positions/velocities/μ, parent indices, or parent orbit radii. `dominant_body`
debug-asserted on empty bodies.

## Fix

- Patched-conics validation checks finite state, horizon, step, every body's
  finite position/velocity and positive finite μ, and valid declared parent
  geometry (in-range non-self parent with finite positive semi-major axis).
- Invalid infallible predictions return an empty trajectory without panicking;
  maneuver entry points return `ManeuverPredictionError::InvalidState`;
  `dominant_body` returns index 0 for empty/non-finite input.
- Test slicing uses references to avoid clippy test warnings.

## Regression coverage

- `invalid_patched_conic_inputs_fail_closed_without_panicking`

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
trajectory domain tests                                24 passed
full --lib suite                                       1578 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. All
three committed flight baselines passed unchanged. No device frame is claimed.

## Changed files

- `src/domain/services/trajectory.rs`
- `openspec/specs/telemetry-ui/spec.md`
- `docs/scientific_correctness_audit.md`
- `docs/progress/2026-12-24-patched-conics-failclosed.md`
