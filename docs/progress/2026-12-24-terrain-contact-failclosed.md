# 2026-12-24 — Terrain contact and resting resolution fail closed

Scope: `domain::services::terrain_collision` radial/surface sampling, altitude
queries, velocity decomposition, resting-contact resolution, and liftoff gate.

## Defect

- `radial_direction` returned a `NaN` vector for non-finite coordinates and
  `surface_normal` propagated it through finite differences; `sample_surface`
  propagated non-finite source heights/slopes and accepted non-positive radii.
- `radar_altitude_m`/`contact_altitude_m` queried terrain at non-finite
  coordinates/radii and clamped the resulting `NaN` altitude with `.max(0.0)`
  (which returns 0), masking corrupt state as surface contact;
  `contact_surface_height_m` passed non-finite heights through.
- `decompose_velocity` propagated non-finite velocity/normal vectors.
- `resolve_resting_contact` emitted `NaN`/infinite positions and velocities for
  non-finite state, zero normals, non-positive radii, or non-finite/negative
  timesteps.
- `liftoff_from_rest` treated a negative weight as breakable by non-negative
  thrust.

## Fix

- Terrain sampling validates coordinates/radii/source heights; invalid
  coordinates return zero directions, invalid samples return neutral zero
  height/normal/slope, and surface normals fall back to the radial direction for
  degenerate/invalid differences.
- Radar/contact altitude validates position, radius, and selected source height
  and fails closed to zero (surface) for invalid values.
- Velocity decomposition validates vectors/normals and returns zero components.
- Resting-contact resolution validates position, velocity, radius, normal, and
  timestep, returning finite unchanged state on invalid inputs (non-finite
  vectors become zero).
- Liftoff requires finite non-negative thrust and weight.

## Regression coverage

- `non_finite_terrain_contact_inputs_fail_closed`

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
terrain_collision domain tests                         21 passed
full --lib suite                                       1571 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. All
three committed flight baselines passed unchanged. No device frame is claimed.

## Changed files

- `src/domain/services/terrain_collision.rs`
- `openspec/specs/terrain-collision/spec.md`
- `docs/scientific_correctness_audit.md`
- `docs/progress/2026-12-24-terrain-contact-failclosed.md`
