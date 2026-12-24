# 2026-12-24 — Terrain/helper samplers, DEM lookup, shell bounds, and UTC years fail closed

Scope: surface-fields and land-cover packages, vegetation selection, volumetric
rock-shell requests and streaming gate, terrain hypsometry, eroded-terrain
coordinates, DEM patch metadata, and UTC year validation.

## Defects

- `SurfaceFieldsPackage::from_samples` and `LandCoverPackage::from_samples`
  accepted infinite coverage bounds; sampling then computed `NaN` indices and
  fabricated `Some` samples. `SurfaceFieldsSample::new` preserved non-finite
  channels through `f32::clamp`.
- `build_rock_shell` accepted non-finite `cell_m`/bounds through `<= 0` guards
  and reached `VoxelGrid::new`'s positive-cell assertion; the streaming
  `volumetric_bake_for` had the same unguarded arithmetic.
- `measure_terrain_metrics` returned `NaN` for `land_mean_m` on an all-ocean
  source (`0 / 0`).
- `select_species` did not check latitude, moisture, slope, or density for
  finiteness and selected `Shrub` for `NaN` inputs.
- `canonical_lat_lon` asserted finite coordinates, panicking on invalid
  `ErodedTerrainSource` queries.
- `DemMetadataPyramid::metadata_for` indexed tile metadata without bounds
  checking, panicking or reading another face for out-of-range patches.
- `UtcDateTime::julian_date` evaluated `year + 4_716` in `i32` without a year
  range and could overflow on malformed years/LSK dates.

## Fix

- Package constructors require finite bounds; sampling rejects non-finite
  coordinates to `None`; non-finite sample channels fail closed to zero.
- Shell and streaming requests validate finite positive bounds/cell sizes,
  check finite coordinates/directions, and use checked grid dimension/sample
  arithmetic.
- All-ocean hypsometry returns a finite zero land mean/fraction.
- Species selection rejects non-finite site inputs to `None`.
- Invalid eroded-terrain coordinates canonicalize to `(0, 0)` instead of
  panicking.
- Invalid DEM patch tile coordinates fall back to the enclosing whole-face
  metadata and oversized shifts use checked shifts.
- UTC years are bounded to `[-9999, 9999]`; invalid dates return
  `InvalidUtcDateTime` and invalid LSK dates map to `InvalidLskEntry`.

## Regression coverage

- `non_finite_bounds_and_coordinates_fail_closed` (surface fields and land cover)
- `non_finite_species_inputs_fail_closed`
- `non_finite_terrain_query_coordinates_do_not_panic`
- `all_ocean_hypsometry_is_finite`
- `out_of_range_patch_geometry_falls_back_to_the_face_bound`
- `out_of_range_utc_years_fail_as_errors_without_overflow`
- `non_finite_shell_inputs_return_none_without_panicking`
- `volumetric_bake_gating_respects_switch_level_and_cap` (extended)

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
targeted SC-74 tests                                   9 passed
full --lib suite                                       1588 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. All
three committed flight baselines passed unchanged. No device frame is claimed.

## Changed files

- `src/domain/services/surface_fields.rs`
- `src/domain/services/land_cover.rs`
- `src/domain/services/vegetation.rs`
- `src/domain/services/volumetric_geology/shell.rs`
- `src/infrastructure/bevy_adapters/terrain/streaming.rs`
- `src/domain/services/terrain_metrics/mod.rs`
- `src/domain/services/terrain_metrics/tests.rs`
- `src/domain/services/erosion/simulate.rs`
- `src/domain/services/erosion/mod.rs`
- `src/domain/services/dem_terrain_source.rs`
- `src/domain/services/simulation_epoch.rs`
- `openspec/specs/terrain-source/spec.md`
- `openspec/specs/vegetation-species/spec.md`
- `openspec/specs/simulation-epoch/spec.md`
- `docs/scientific_correctness_audit.md`
- `docs/progress/2026-12-24-helper-sampling-failclosed.md`
