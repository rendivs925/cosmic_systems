# 2026-12-14 — Reference-frame audit fixes: Earth datum, globe UVs, degenerate axis

Scope: the read-only reference-frame audit in this session and the contained
P0/P1 corrections it identified, plus the elapsed-time conversion. Rendering
chirality is documented as a presentation decision, not silently changed.

## Confirmed defects fixed

1. **Earth DEM vertical datum.** `DemTerrainSource` consumed WGS-84 ellipsoidal
   heights but every consumer added them to the 6,371,000 m catalog mean radius.
   The new `DemVerticalDatum::Wgs84Ellipsoidal` adds
   `wgs84_mean_sphere_offset_m(lat)` at query time to both `height_m` and
   `sea_level_height_m`, and widens `elevation_bounds_m` by the offset interval.
   `mean_radius + height` is now the WGS-84 ellipsoid surface, while orthometric
   relief (`height - sea_level`) is unchanged. Offsets: +7,137.0 m at the
   equator, −14,247.686 m at the poles, +2,265.803 m at KSC's geocentric
   latitude (28.4469°). Measured Mars/Moon sources remain mean-radius; the
   ETOPO1 fallback remains unchanged.
   - `DemVerticalDatum` is selected only through
     `EarthTerrainSource::new` / `with_dem_path_and_geoid`; generic
     `from_path_with_geoid` remains the mean-radius constructor used by tests.
   - `TerrainSource::radial_datum_offset_m` exposes the datum shift so a site
     record can recover the original ellipsoidal height.
   - `LaunchSiteCoordinates.altitude_m` is documented as the terrain reference
     datum, not directly the ellipsoidal height expected by the pure geodetic
     conversion.

2. **Textured planet globes were in the wrong mesh frame.** Bevy 0.17's UV
   sphere has its pole on +Z and longitude +X→+Y; the project body frame is
   Y-up (+Y north, +Z east) and terrain UVs are `(lon+180)/360, (90-lat)/180`.
   The mesh-to-terrain mapping was a reflection (det −1), so no rotation could
   align it. `create_uv_sphere_mesh` and `create_flight_globe_mesh` now use the
   shared `terrain_frame_uv_sphere_mesh`, which builds the pole on +Y and
   east-positive longitude with outward winding. A known-coordinate test pins
   KSC's UV to its authoritative terrain direction.

3. **Degenerate equatorial reference axis.** When the rotation axis was parallel
   to ICRF +X, `inertial_equatorial_reference_x_axis` fell back to the rotating
   prime meridian, making RAAN time-dependent. It now projects +X, then +Y, then
   +Z, and returns a fixed inertial axis. A test with a +X pole and two body
   spins asserts the reference does not move.

4. **Spherical ENU call sites.** `enu_basis` is a spherical radial basis, but
   launch pad and contact code passed WGS-84 geodetic latitude directly. They
   now pass the terrain-radial latitude from `geodetic_to_terrain_lat_lon`.
   `body_fixed_to_local_tangent` is documented as spherical, not ellipsoid-normal.

5. **Elapsed SI→TDB.** `SimulationTime::sim_time_s` is now documented and
   consumed as a TT duration. `LeapSecondTable::epoch_from_tt_julian_date`
   derives TDB with the LSK's `DELTET` periodic model instead of adding the
   elapsed duration directly to a TDB coordinate. The TDB−TT offset is bounded
   by roughly 3 ms; the old "~3 ms/day" wording described the periodic term's
   derivative and is corrected in the corresponding records.

6. **Textured moon meshes.** The rocket moon proxy used Bevy's default
   icosphere, which carries no equirectangular UV layout, so a moon albedo was
   sampled as one texel. It now uses the shared terrain-frame flight-globe UV
   sphere. Non-Earth spherical geodesy is documented as an explicit
   approximation that needs sourced IAU ellipsoid parameters for oblate bodies.

7. **Patch-level datum error.** `DemTerrainSource::patch_geometric_error`
   combines the stored patch height error with the latitude-dependent datum
   offset range sampled at the patch corners and center. Coarse patches keep
   their wider ellipsoid offset error; fine patches shrink it.

8. **Moon rotation.** Kernel-backed rocket moons now take their rotation from
   the shared ephemeris `BodyOrientation` instead of staying at identity.
   Kernel-less moons use the catalog spin-parameter fallback
   (`catalog_body_fixed_to_inertial_rotation_from_parameters`).

9. **Explicit right-handed ecliptic constructor.**
   `orbital_elements_from_state_in_right_handed_ecliptic_frame` names the
   convention; the older name delegates to it. `simulation_analysis` documents
   that it reads only frame-independent scalars from the reflected state. The
   element struct doc no longer claims a single planet-centered frame.

10. **General ellipsoid datum path.** `GeodeticDatum::Ellipsoid` and the
    explicit `geodetic_to_body_fixed_in_datum` / `body_fixed_to_geodetic_in_datum`
    entry points generalize the WGS-84 formulas to any sourced semi-major axis
    and inverse flattening. `geodetic_datum` still selects WGS-84 for Earth and
    spherical for other bodies, so no planetary parameters are invented; a
    future sourced Mars/Jupiter/Saturn ellipsoid only needs to return this
    variant. Invalid parameters fall back to a sphere without NaNs.

11. **f64 launch-site coordinates.** `LaunchSiteCoordinates` latitude, longitude
    and altitude are now f64, removing the ~0.6 m f32 site quantization. The
    two committed ascent baselines were re-recorded through the explicit
    `REGRESSION_RECORD` workflow because the f64 site shifts the early ascent
    by ~0.25 m, beyond the 1 mm baseline tolerance. The KSC Earth-fixed
    validation residual dropped from 0.4786 m to 0.4034 m against the 1 m budget.

12. **Sourced non-Earth ellipsoids.** `PlanetConfig`/`Planet` now carry an
    optional `PlanetEllipsoid` (`semi_major_axis_m`, `inverse_flattening`).
    Mercury, the Moon, Mars, Jupiter, Saturn, Uranus and Neptune use NASA NSSDC
    planetary fact-sheet values (equatorial radius and flattening; source dates
    in the catalog comments). `geodetic_datum` selects those ellipsoids; Venus
    (flattening 0 within quoted precision) and bodies without a sourced entry
    remain explicitly spherical. The Moon LOLA and Mars MOLA DEMs add the
    catalog ellipsoid-to-mean-radius offset so their mounted surfaces lie on
    their reference ellipsoids, not the catalog mean spheres.

13. **Invalid geodetic input hardening.** `ellipsoid_mean_sphere_offset_m` /
    `wgs84_mean_sphere_offset_m` now return `0.0` for non-finite latitude or
    invalid ellipsoid parameters instead of `−mean_radius`; the DEM source
    guards non-finite latitude/longitude in `radial_datum_offset_m` and
    `sea_level_height_m`. `body_fixed_to_geodetic` and `_in_datum` now return
    `Result<LaunchSiteCoordinates, GeodeticConversionError>` and reject
    non-finite positions and the planetary centre instead of fabricating the
    north pole.

14. **Runtime terrain-site conversion.** Added
    `terrain_site_to_body_fixed`, which applies a terrain-datum site altitude
    to the catalog mean radius on the geodetic surface direction.
    `rocket_spawning` and guidance now use it; `geodetic_to_body_fixed` stays
    the pure ellipsoidal conversion, with the `LaunchSiteCoordinates` contract
    documented.

15. **TDB duration convention.** Long-arc horizons/checkpoints and ephemeris
    orbit-sampling offsets are documented as TDB coordinate seconds; TT elapsed
    simulation time must convert through the LSK model before entering those
    APIs.

## Documented, not changed

- The project solar-inertial frame is an improper reflection of ICRF. A
  right-handed Bevy camera therefore renders a mirror image. The module docs now
  state the consequence and the rule: accept it explicitly as a display
  convention or apply one render-boundary reflection; never change scientific
  state or individual objects.
- Venus (flattening 0 within quoted fact-sheet precision), the Sun, and the
  moons without a sourced ellipsoid entry remain on the spherical catalog
  approximation.
- `SimulationTime` now derives TDB from the elapsed TT duration through the LSK
  periodic model. **Corrected 2026-12-14:** the earlier "~3 ms/day" statement
  described the periodic term's derivative; TDB−TT is bounded by roughly 3 ms
  and does not accumulate with mission duration.
- `orbital_elements_from_state` keeps its right-handed +Z convention for
  compatibility, with a doc warning that it is not the project flight frame.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
cargo_android.sh check --tests --features dem          clean
cargo_android.sh clippy --lib --tests --features dem   5 pre-existing test warnings, 0 crate warnings
targeted wgs84 / datum / uv sphere / degenerate tests  4 + 1 + 1 passed
reference_frames filter                                30 passed
rocket_spawning filter                                 12 passed
dem_terrain_source filter                              21 passed
planet_factory filter                                  11 passed
contact / flight_conditions filters                     4 passed
simulation_time / simulation_epoch filters             19 + 9 passed
rocket::planet filter                                  16 passed
rocket::guidance filter                                11 passed
long_arc_propagation filter                            13 passed
physics_orbital / simulation_analysis filters          31 + 6 passed
full --lib suite                                       1496 passed, 7 failed, 1 ignored
scripts/validate_ephemeris.sh                          15 passed, 0 failed, 0 unverified (KSC residual 0.4034 m)
```

The 7 full-suite failures are the pre-existing terrain-payload dependencies
(`earth_etopo2022_30s_ice_surface_cs2048_v3.csdem`, regional payloads,
overview albedo and Papuan scatter/LOD). They are not frame or datum
regressions; the same failure set was present before this change.

Test binaries on this host need `LD_LIBRARY_PATH=/data/data/com.termux/files/usr/lib`
and `CARGO_MANIFEST_DIR` set when executed directly; the cargo wrapper builds
them but does not export the runtime library path.
