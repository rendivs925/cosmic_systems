# 2026-12-18 — Landing-gear tip-over uses the support-polygon inradius

Scope: audit the quasi-static tip-over criterion in
`src/domain/services/landing_gear.rs` and its ground-contact callers.

## Defect

`LandingGearSpec::tips_over` and both ground-contact topple entry points used
`topple_critical_angle_rad(base_radius_m, com_height_m)` = `atan(r / h)` for
evenly spaced legs. That treats the support region as the full circle of foot
radius `r`. The actual support polygon is a regular `n`-gon with vertices at
radius `r`; its nearest edge (the apothem or inradius) is at
`r · cos(π / n)`. For the four-leg Falcon 9 geometry (`r = 4.5 m`,
`h = 35 m`) the old critical lean was **7.33°** instead of **5.19°**, so a
vehicle leaning toward an edge midpoint could be reported stable after its
center of mass had left the support polygon. The old comment called the
foot-radius value a conservative bound; it was non-conservative.

## Fix

- Added `topple_critical_angle_for_legs(base_radius_m, leg_count,
  com_height_m)` using `r · cos(π / leg_count)`, returning zero for fewer than
  three legs or non-finite geometry.
- `LandingGearSpec::tips_over` uses the count-aware function, and
  `LandingGearSpec::critical_lean_angle_rad` exposes the boundary.
- Both `arm_topple_if_leaning` and `monitor_grounded_topple` share one
  `ground_critical_angle` helper that uses the leg polygon when deployed legs
  are present and the circular bare-hull radius otherwise.
- Hardened `topple_critical_angle_rad` to reject non-finite inputs instead of
  returning NaN.

Regression tests:

- `support_polygon_critical_angle_uses_the_inradius` checks 3-, 4- and 6-leg
  boundaries against `atan(r·cos(π/n)/h)`, verifies each is stricter than the
  foot-circle angle, and rejects invalid leg counts/non-finite radii.
- `tip_over_boundary_is_exclusive` and `critical_angle_matches_tips_over_boundary`
  now use the count-aware boundary and include the too-few-legs degenerate case.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
landing_gear filter                                    all passed
determinism_regression_tests                           8 passed; all three baselines unchanged
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
full --lib suite                                       1509 passed, 7 failed, 1 ignored
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. The
verified deck landings tilt under 1°, well inside both the old and corrected
support boundaries; this is a pure domain/contact fix with no device frame
claimed.

## Changed files

- `src/domain/services/landing_gear.rs` — polygon inradius criterion, helper,
  finite-input guard and regression tests.
- `src/infrastructure/bevy_adapters/rocket/contact/topple.rs` — shared
  deployed-leg/bare-hull critical-angle selection.
- `openspec/specs/staging-recovery/spec.md` — support-polygon scenario.
- `docs/scientific_correctness_audit.md` — SC-31 record.
