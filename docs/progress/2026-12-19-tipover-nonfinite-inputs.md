# 2026-12-19 — Tip-over check fails closed on non-finite tilt/CoM height

Scope: audit `LandingGearSpec::tips_over` in
`src/domain/services/landing_gear.rs`.

## Defect

The check was a single strict comparison, `tilt_deg.to_radians() > critical`.
A `NaN` tilt made that comparison false and reported the vehicle as stable;
non-finite CoM height fell through to a zero critical angle, where zero tilt
is still below the exclusive boundary and reported stable as well.

## Fix

`LandingGearSpec::tips_over` now returns `true` immediately when either
`tilt_deg` or `com_height_m` is non-finite. Finite geometry and tilt retain
the exact previous exclusive comparison against
`topple_critical_angle_for_legs`.

Regression coverage: `tip_over_boundary_is_exclusive` now checks `NaN`,
`+∞`, and `−∞` for both tilt and CoM height, and still passes the finite
four-leg boundary and degenerate-geometry cases.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
landing_gear filter                                    17 passed
committed flight baselines                             included in full suite; all three unchanged
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
full --lib suite                                       1520 passed, 7 failed, 1 ignored
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. No
device frame is claimed.

## Changed files

- `src/domain/services/landing_gear.rs` — non-finite tip-over guard and test.
- `openspec/specs/staging-recovery/spec.md` — tip-over scenario update.
- `docs/scientific_correctness_audit.md` — SC-43 record.
