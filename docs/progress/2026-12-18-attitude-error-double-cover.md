# 2026-12-18 — Attitude error shortest-rotation and quaternion-sign fix

Scope: audit the PID attitude error against the quaternion double cover
(`q` and `-q` are the same physical attitude). Two public functions in
`src/domain/services/control.rs` depended on the stored quaternion sign.

## Defect

`attitude_error_body(target, current)` formed `q_err = target * current⁻¹` and
used `angle = 2·atan2(|xyz|, w)` without selecting the shorter of `q_err` and
`-q_err`. `attitude_error_angle` did the same.

For a 190° rotation about +Y the stored quaternion has `w < 0`. The old code
reported a **−190°** rotation vector about +Y. That final rotation is equivalent
to the physical shortest correction **+170°**, but the PID consumes the vector
as an error signal: it commanded the opposite torque direction with a larger
magnitude. Negating either the target or the current quaternion changed the
torque sign and magnitude even though the physical attitude did not change.

## Fix

`shortest_target_error_rotation` returns `target * current.conjugate()` with
its sign canonicalized when `w < 0`. Both `attitude_error_body` and
`attitude_error_angle` use it, so the error vector is the shortest rotation and
its magnitude lies in `[0, π]`.

Regression test
`domain::services::control::tests::error_uses_the_shortest_rotation_and_ignores_quaternion_sign`
pins a 190° current attitude to a +170° correction about +Y, checks all
negated-quaternion combinations produce the same error vector and angle, and
asserts the PID command torque points in the shortest direction and is
sign-invariant.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
services::control::tests                               7 passed
determinism_regression_tests                           8 passed; all three baselines unchanged
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
full --lib suite                                       1507 passed, 7 failed, 1 ignored
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. No
flight baseline was re-recorded: all three recorded trajectories were
bitwise-unchanged by the canonicalization.

## Changed files

- `src/domain/services/control.rs` — shortest rotation helper, regression test.
- `openspec/specs/rocket-guidance-control/spec.md` — shortest-rotation
  scenario.
- `docs/scientific_correctness_audit.md` — SC-29 record.
