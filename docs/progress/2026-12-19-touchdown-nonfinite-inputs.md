# 2026-12-19 — Touchdown verdict fails closed on non-finite measurements

Scope: audit `evaluate_touchdown` in
`src/domain/services/terrain_collision.rs`.

## Defect

`evaluate_touchdown` used only `>` comparisons against the criteria limits.
A `NaN` descent speed, lateral speed, slope, tilt, angular rate, or criterion
limit makes every comparison false, so the function returned
`GroundContact::Landed`. Negative infinity also passed the upper-bound-only
checks. An unknown/corrupt touchdown state could therefore be accepted as a
landing.

## Fix

`evaluate_touchdown` now returns `GroundContact::Crash` unless all five
measured values and all five criterion limits (`max_vertical_speed_mps`,
`max_lateral_speed_mps`, `max_slope_deg`, `max_tilt_deg`,
`max_angular_rate_radps`) are finite, then applies the existing comparisons
unchanged.

Regression coverage:

- `non_finite_touchdown_inputs_crash` injects `NaN`, `+∞`, and `−∞` into each
  measurement and verifies `Crash`.
- The same test marks each criterion limit non-finite and verifies no state is
  accepted.
- Existing boundary, tumbling-body, slope, tilt, and speed tests pass
  unchanged.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
terrain_collision filter                               20 passed
committed flight baselines                             included in full suite; all three unchanged
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
full --lib suite                                       1519 passed, 7 failed, 1 ignored
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. No
device frame is claimed.

## Changed files

- `src/domain/services/terrain_collision.rs` — finite-input crash guard and
  regression test.
- `openspec/specs/terrain-collision/spec.md` — touchdown fail-closed scenario.
- `docs/scientific_correctness_audit.md` — SC-41 record.
