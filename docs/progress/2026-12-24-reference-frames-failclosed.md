# 2026-12-24 — Reference-frame conversions fail closed

Scope: `domain::services::reference_frames` geodetic/terrain/inertial
conversions, catalog spin fallback, local tangent basis, and barycentric state
subtraction.

## Defect

- `geodetic_to_body_fixed_in_datum` accepted non-finite/out-of-range site
  coordinates and invalid spherical radii into NaN positions.
  `terrain_site_to_body_fixed` and `geodetic_to_terrain_lat_lon` constructed
  `LaunchSiteCoordinates::new`, which panics on corrupt site fields.
- `terrain_lat_lon_to_body_fixed` had no finite guard;
  `body_fixed_to_terrain_lat_lon` could hide non-finite input as `(0, 0)`.
- `catalog_body_fixed_to_inertial_rotation_from_parameters` applied a `NaN`
  axial tilt directly into a `NaN` quaternion and could overflow spin to a
  non-finite rotation.
- Body-fixed/inertial position, rotation, angular-velocity, and
  surface-velocity helpers propagated non-finite orientations/positions/omega;
  `enu_basis` and local-tangent helpers propagated non-finite coordinates.
- Barycentric relative-state subtraction propagated non-finite body states.

## Fix

- Frame conversions validate coordinate finiteness/latitude range, planet/site
  geometry, orientation matrices, angular velocities, and barycentric states.
  Invalid spherical datum radii fall back to a finite unit sphere like the
  existing invalid-ellipsoid fallback.
- Invalid vector conversions return zero vectors (or neutral `(0, 0)` terrain
  lat/lon), invalid catalog spin returns a finite unit quaternion (identity when
  invalid tilt/time at zero spin), and non-finite barycentric states return
  `RelativeStateError::NonFiniteState`.
- Corrupt site fields no longer reach panicking constructors.

## Regression coverage

- `non_finite_reference_frame_inputs_fail_closed`

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
reference_frames domain tests                          34 passed
full --lib suite                                       1572 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. All
three committed flight baselines passed unchanged. No device frame is claimed.

## Changed files

- `src/domain/services/reference_frames.rs`
- `openspec/specs/reference-frames/spec.md`
- `docs/scientific_correctness_audit.md`
- `docs/progress/2026-12-24-reference-frames-failclosed.md`
