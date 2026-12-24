# 2026-12-24 — Sourced IAU 2006/2000A ecliptic-of-date conversions

Scope: `domain::services::reference_frames` external comparison conversions.
The fixed J2000 solar-inertial flight mapping is deliberately unchanged.

## Gap

`icrf_j2000_to_solar_inertial` rotates ICRF equatorial axes by the fixed IAU
1976 J2000 mean obliquity (84381.448 arcsec) and omits IAU 2006 frame bias
(~0.02 arcsec), precession, and nutation. That is the project's fixed J2000
mean-ecliptic flight convention, so applying a date-dependent frame there would
rotate every flight vector and move the committed baselines. External
mean-of-date and true-of-date ecliptic comparisons had no shared converter for
the missing model.

## Fix

- Added direct `sofars = "0.6.3"` use (already present transitively through
  `anise`) in `reference_frames.rs`.
- Added `icrf_to_mean_ecliptic_of_date` and `mean_ecliptic_of_date_to_icrf`
  wrapping SOFA `iauEcm06` (frame bias, IAU 2006 precession, mean obliquity) in
  standard right-handed ecliptic-of-date axes.
- Added `icrf_to_true_ecliptic_of_date` and `true_ecliptic_of_date_to_icrf`
  composing SOFA `iauPn06a` bias-precession-nutation with mean obliquity plus
  nutation in obliquity (true obliquity).
- Non-finite directions or TT Julian dates and non-finite results fail closed
  to `DVec3::ZERO`, including polynomial overflow at extreme finite dates.
- Documented that the internal fixed J2000 flight mapping remains unchanged;
  the new converters are for external date-frame comparisons.

## Regression coverage

- `ecliptic_of_date_conversions_match_sofars_iau2006_reference_values` pins all
  three basis columns against SOFA `iauEcm06` and `iauPn06a` reference values,
  checks inverses, and checks AU-scale round trips within 1 cm.
- `ecliptic_of_date_conversions_fail_closed_on_invalid_inputs` covers NaN and
  infinite dates, non-finite directions, and `f64::MAX` polynomial overflow.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
ecliptic_of_date targeted tests                        2 passed
reference_frames domain tests                         36 passed
committed baseline tests                               3 passed unchanged
full --lib suite                                       1595 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests
(overview albedo/payload pyramid/Papua fixtures), not frame regressions. All
three committed flight baselines passed unchanged. No device frame is claimed.

## Changed files

- `Cargo.toml`
- `src/domain/services/reference_frames.rs`
- `openspec/specs/reference-frames/spec.md`
- `.opencode/skills/reference-frames-and-precision/SKILL.md`
- `docs/scientific_correctness_audit.md`
- `docs/progress/2026-12-24-ecliptic-of-date-iau2006.md`
