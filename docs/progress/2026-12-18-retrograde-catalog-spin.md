# 2026-12-18 — Catalog rotation fallback honours retrograde periods

Scope: audit catalog spin parameters used by presentation-only bodies without a
kernel orientation.

## Defect

`catalog_body_fixed_to_inertial_rotation_from_parameters` in
`src/domain/services/reference_frames.rs` computed `spin_rad` only when
`rotation_period_hours > 0.0`. The catalog encodes retrograde rotation with a
negative period — Venus is `-5832.6` h and Uranus `-17.24` h — so the guard
collapsed any negative-period body to zero rotation. A body using this fallback
would be frozen instead of spinning retrograde.

## Fix

The guard now accepts any finite non-zero `rotation_period_hours`; the signed
value enters the spin angle so a negative period reverses the rotation sense.
Zero remains the explicit no-spin case for fixed test bodies. The doc comment
states the negative-period contract.

Regression test
`catalog_fallback_spin_honours_a_retrograde_negative_period` checks that ±24 h
over a quarter day produces +90° and −90° rotations about the spin axis, that
the two differ, and that a zero period stays identity.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
catalog_fallback_spin filter                           1 passed
determinism_regression_tests                           8 passed; all three baselines unchanged
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
full --lib suite                                       1508 passed, 7 failed, 1 ignored
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. This
is a pure domain fix; no device or visual frame is claimed.

## Changed files

- `src/domain/services/reference_frames.rs` — negative-period guard and test.
- `openspec/specs/reference-frames/spec.md` — retrograde catalog fallback
  scenario.
- `docs/scientific_correctness_audit.md` — SC-30 record.
