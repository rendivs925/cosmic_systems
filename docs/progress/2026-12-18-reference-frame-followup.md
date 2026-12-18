# 2026-12-18 — Terrain site placement consistency and frame-convention follow-up

Scope: follow-up to the 2026-12-14 reference-frame audit. Fix one remaining
terrain-radial/ellipsoid-normal placement inconsistency in pre-launch contact,
and make the fixed J2000 ecliptic and radial-terrain conventions explicit with
quantitative tests. Camera chirality remains an open presentation decision and
is not changed here.

## Confirmed defect fixed — pre-launch pad reset used the ellipsoid-normal direction

`resolve_ground_contact` rebuilt a `PreLaunch` vehicle at

```text
geodetic_to_body_fixed(launch_site, planet).normalize()
    * (mean_radius + terrain_sample.height_m)
```

`launch_site.altitude_m` is the terrain height (a radial offset from the
catalog mean sphere), but `geodetic_to_body_fixed` treats it as an ellipsoidal
height along the ellipsoid normal. Normalising that point gives the radial
direction of the ellipsoid-normal offset point, not the terrain-radial
direction of the launch site. Launch spawn and guidance already use
`terrain_site_to_body_fixed`; the pre-launch contact reset therefore disagreed
with both.

Effect on WGS-84: the normal-to-radial angle is up to ~0.19° near 45° geodetic
latitude. At 45°, 10 km altitude, the horizontal separation between the radial
terrain placement and the ellipsoid-normal placement is 33.584 m. At KSC
(28.5721°), the same direction error is about 2.82 m at 1 km altitude and
28.11 m at 10 km altitude. The launch site's actual pad radius came from the
terrain sample, so only the direction was wrong, but the mismatch is the same
high-altitude placement error class as D7.

**Fix.** `resolve_ground_contact` now builds the pad as

```text
terrain_lat_lon_to_body_fixed(pad_latitude_deg, pad_longitude_deg)
    * (radius_m + pad_sample.height_m)
```

using the terrain-radial latitude/longitude already obtained from
`geodetic_to_terrain_lat_lon`. This matches `terrain_site_to_body_fixed` and
the terrain height field without allocating a site record per tick. The
pre-launch guidance test now uses `terrain_site_to_body_fixed` for its expected
target as well.

**Regression test.**
`infrastructure::bevy_adapters::rocket::tests::ground_contact_tests::prelaunch_vehicle_remains_at_its_rotating_launch_site`
now asserts the body-fixed direction matches `terrain_lat_lon_to_body_fixed`
within 1e-12 rad and the stack centre sits 5 m above the pinned pad within
1e-6 m. The old formulation fails the direction assertion at the default KSC
site altitude.

## Documented and tested — radial terrain height versus ellipsoid-normal height

The difference is intentional for the cube-sphere terrain model: terrain
heights and runtime launch-site altitudes are radial offsets from the catalog
mean sphere, while pure geodetic conversions apply ellipsoidal height along the
reference-ellipsoid normal. Module and function docs now state the contract and
the magnitude. No conversion behavior was changed.

**Test.**
`domain::services::reference_frames::tests::terrain_radial_and_ellipsoid_normal_altitudes_separate_horizontally`
builds both placements for a WGS-84 site at 45° geodetic latitude and 10 km
altitude, verifies terrain altitude only scales the radial direction
(1e-15 direction agreement), and pins the horizontal separation to
33.584 ± 0.05 m.

## Documented and tested — fixed J2000 mean-ecliptic convention

`icrf_j2000_to_solar_inertial` uses the fixed IAU 1976 J2000 mean obliquity
(84381.448 arcsec) and then the axis swap to (+X, ecliptic north, +ecliptic Y).
It does not apply ICRF frame bias (~0.02 arcsec, about 15 km at 1 AU),
precession, or nutation. The destination is a fixed J2000 mean-ecliptic
convention, not the true ecliptic of date (which precesses by roughly
50 arcsec/year). All physics and presentation consume the same mapping, so the
simulation remains internally consistent; external true-of-date ecliptic
comparisons must apply the missing model first. No behavior or constant was
changed.

**Test.**
`domain::services::reference_frames::tests::fixed_j2000_ecliptic_map_round_trips_and_maps_ecliptic_north`
verifies the ecliptic north pole maps to project +Y, the inverse returns it,
and a vector at 1e11 m scale round-trips within 1e-4 m.

## Still open

- **Camera chirality (D1).** `icrf_j2000_to_solar_inertial` has determinant −1,
  so a right-handed Bevy camera renders a mirrored image. No change here; this
  needs a deliberate display policy or one render-boundary reflection plus
  device visual verification. This host has no display or adb.
- **Seven full-suite failures** remain the known missing terrain-payload tests
  (`earth_etopo2022_30s_ice_surface_cs2048_v3.csdem`, regional Papuan payloads,
  overview albedo, scatter/LOD fixtures). They are unchanged and are not frame
  regressions.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
cargo_android.sh check --tests --features dem          clean
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
reference_frames filter                                32 passed
prelaunch_vehicle_remains_at_its_rotating_launch_site 1 passed
ground_pad_target_follows_the_rotating_body            1 passed
rocket_spawning filter                                 12 passed
full --lib suite                                       1498 passed, 7 failed, 1 ignored
scripts/validate_ephemeris.sh                          15 passed, 0 failed, 0 unverified
```

The full-suite 7 failures are exactly the payload-dependent terrain set listed
above. All committed ascent/gravity-turn/orbit-insertion baselines still pass;
none was re-recorded.

## Changed files

- `src/infrastructure/bevy_adapters/rocket/contact/mod.rs` — radial pad reset.
- `src/domain/services/reference_frames.rs` — fixed-J2000/radial-height docs
  and two regression tests.
- `src/infrastructure/bevy_adapters/rocket/tests.rs` — tightened pre-launch
  direction and center-height assertion.
- `src/infrastructure/bevy_adapters/rocket/guidance.rs` — test expectation
  uses `terrain_site_to_body_fixed`.
- `.opencode/skills/reference-frames-and-precision/SKILL.md` — convention rules.
