# 2026-12-20 — Topple rotation preserves an orthonormal body frame

Scope: audit `advance_topple` in
`src/infrastructure/bevy_adapters/rocket/contact/topple.rs` against the rigid
rotation contract for a tipping vehicle.

## Defect

The armed topple mapped the new longitudinal axis `y_new` into an attitude by
building `x_old = (body_y × y_new) × body_y` and `z_new = x_new × y_new`, then
calling `DQuat::from_mat3` on the normalized columns. Algebraically
`(body_y × y_new) × body_y = y_new − body_y(body_y · y_new)`, the component of
`y_new` perpendicular to the *old* `body_y`. It is perpendicular to the old
axis but not to `y_new`; for a one-tick tilt increment it is nearly parallel to
`y_new`, and the cross product `x_new × y_new` shrinks with `sin(Δφ)` before
being normalized. The resulting matrix was not a rotation matrix, so every tick
of a topple wrote a distorted attitude into the authoritative dynamics. The
existing test only checked that the mission ended `Crashed`.

## Fix

`advance_topple` now sets the orientation with the shared
`roll_preserving_attitude_from_direction(y_new, rocket.dynamics.orientation)`.
Both the old and new longitudinal axes lie in the vertical fall plane, so the
shortest-arc rotation is about the horizontal pivot edge; it preserves existing
roll and writes a unit quaternion.

## Regression coverage

- `topple_rotation_stays_orthonormal_and_follows_the_new_axis` starts from a
  0.35 rad leaned attitude with 0.4 rad roll and a 0.2 rad/s fall rate, advances
  one fixed tick, and checks:
  - the quaternion length is 1;
  - body `+Y` matches the analytic new tilt in the fall plane;
  - body `X`, `Y`, `Z` remain pairwise orthogonal unit axes;
  - the old-to-new relative rotation has no component about the old
    longitudinal axis (roll preserved).

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
topple filter                                          4 passed
full --lib suite (with concurrent SC-46 fix present)   1523 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests; all
three committed flight baselines pass unchanged. No device frame is claimed.

## Changed files

- `src/infrastructure/bevy_adapters/rocket/contact/topple.rs` — shortest-arc
  rotation and regression test.
- `openspec/specs/staging-recovery/spec.md` — topple orthonormal-attitude
  scenario.
- `docs/scientific_correctness_audit.md` — SC-45 record.
- `docs/progress/2026-12-20-topple-orientation-basis.md` — this record.
