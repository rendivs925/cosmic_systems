# 2026-12-24 — Raster, appearance, and scalar gravity helpers fail closed

Scope: global raster/geoid sampling, soil texture normalization, climate wind
projection, planet visual-rotation/radius utilities, and scalar gravity helpers.

## Defect

- `GlobalRasterSpec::sample_m` turned non-finite coordinates into `NaN`
  interpolation, indexed truncated rasters without a length check, and
  `GeoidModel::undulation_m` propagated the result.
- `SoilTexture::from_percentages` ignored a single non-finite percentage via
  `.max(0.0)` and normalized the remaining channels instead of neutral loam.
- `ClimateSample::wind_direction_xz` propagated non-finite coordinates/winds.
- `calculate_planet_rotation_f64`/`calculate_visual_radius` propagated
  non-finite or zero-period inputs into `NaN`/infinite rotation or radius.
- `gravitational_parameter`/`circular_orbit_speed_mps` propagated non-finite or
  non-positive mass/radius into `NaN`, infinity, or negative μ.

## Fix

- Raster/geoid sampling validates finite coordinates, layout, and raster length,
  returning zero metres on invalid/truncated input.
- Soil rejects non-finite percentages to neutral loam; climate wind returns the
  calm eastward fallback; planet rotation/visual radius return zero; scalar
  gravity parameter/speed helpers return zero on invalid mass/radius/overflow.
- Finite valid values are unchanged.

## Regression coverage

- `non_finite_or_truncated_raster_inputs_fail_closed`
- `non_finite_coordinates_return_zero_undulation`
- `non_finite_texture_percentages_fall_back_to_loam`
- `wind_direction_projects_into_the_body_fixed_xz_plane` (extended)
- `non_finite_rotation_and_visual_inputs_fail_closed`
- `non_finite_scalar_gravity_inputs_fail_closed`

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
global_raster/geoid/soil/climate/physics_utils tests   23 passed
gravity domain tests                                   27 passed
full --lib suite                                       1577 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. All
three committed flight baselines passed unchanged. No device frame is claimed.

## Changed files

- `src/domain/services/global_raster.rs`
- `src/domain/services/geoid.rs`
- `src/domain/services/soil.rs`
- `src/domain/services/climate.rs`
- `src/domain/services/physics_utils.rs`
- `src/domain/services/gravity.rs`
- `openspec/specs/terrain-source/spec.md`
- `openspec/specs/gravity/spec.md`
- `docs/scientific_correctness_audit.md`
- `docs/progress/2026-12-24-raster-appearance-gravity-failclosed.md`
