# 2026-12-25 — Geodetic ENU basis and the refuted SC-07 residual

Scope: verification of `reference_frames::enu_basis` and the
`body_fixed_to_local_tangent` / `local_tangent_to_body_fixed` pair. No
runtime conversion behavior changed.

## Finding

`docs/scientific_correctness_audit.md` recorded under SC-07 that `enu_basis`
built `up` as the radial direction at geodetic latitude instead of the WGS-84
ellipsoid normal, leaving local-tangent heights tilted by ~0.19°. That is not
what the code computes. In the terrain body-fixed axes (+X lon 0, +Y north,
+Z east), `enu_basis` returns

```text
up    = (cos φ cos λ, sin φ, cos φ sin λ)
north = (-sin φ cos λ, cos φ, -sin φ sin λ)
east  = (-sin λ, 0, cos λ)
```

At geodetic latitude φ those are exactly the reference-ellipsoid outward normal
and its geodetic north/east tangents. `body_fixed_to_local_tangent` subtracts
`geodetic_to_body_fixed(origin)` and projects onto this basis. At fixed
geodetic latitude/longitude, increasing ellipsoidal height by 1000 m moves the
point by exactly 1000 m along that normal, so its local tangent is
`(0, 0, 1000)`. The geocentric radial direction of the same surface point is a
different direction, differing by 0.1924° at 45°; that is the terrain-radial
datum direction, not the geodetic local tangent.

The same formula has two legitimate readings and both are now documented:

- Terrain-radial (geocentric) latitude gives the radial terrain ENU frame.
  Pad headings in `rocket_spawning` and pre-launch contact pass
  `geodetic_to_terrain_lat_lon` output for this reason.
- Geodetic latitude gives the ellipsoid-normal geodetic ENU frame.
  `body_fixed_to_local_tangent` uses geodetic latitude and
  `geodetic_to_body_fixed`, so its output is the WGS-84/reference-ellipsoid ENU
  frame (or the radial frame for a spherical datum).

## Changes

- `src/domain/services/reference_frames.rs`: corrected the `enu_basis`,
  `body_fixed_to_local_tangent`, and `local_tangent_to_body_fixed` docs and
  added
  `geodetic_local_tangent_up_is_the_reference_ellipsoid_normal`, which pins the
  ellipsoid-normal vector, orthonormality, the 45° normal-to-radial angle, pure
  local-up mapping of a 1 km normal altitude change, the tangent round trip,
  and the terrain-radial interpretation of `enu_basis`.
- `docs/scientific_correctness_audit.md`: updated the SC-07 row and residual,
  removed the false residual from the recorded-residual list, and added SC-78
  with the evidence.
- `.opencode/skills/reference-frames-and-precision/SKILL.md`: documented the
  latitude-convention distinction for `enu_basis`.
- `docs/progress/DASHBOARD.md`: removed the stale residual statement.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
geodetic_local_tangent_up_is_the_reference_ellipsoid_normal  1 passed
domain::services::reference_frames::tests::           37 passed
committed baseline tests                              3 passed unchanged
full --lib suite                                      1598 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem  0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload/Papua
fixtures, not code or frame regressions.
