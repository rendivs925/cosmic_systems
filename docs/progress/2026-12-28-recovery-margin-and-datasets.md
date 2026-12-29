# 2026-12-28 — Recovery margin, deck datum plane, insertion completion, and datasets

Follow-up to `2026-12-28-scientific-hardening.md`. Scope: recover the landing
propellant margin, fix the deck/ocean datum contact defect, close the
off-nominal insertion-plane skip, measure the 100 m trim deadband, and finish
the two unprovisioned open-science fixtures.

## Recovery entry-burn band and re-placed deck

`EntryBurnPlan::FALCON9_DOWNRANGE` moved from the 70→55 km altitude band to
**45→30 km**. The lower band lets atmospheric drag during and immediately below
the burn contribute deceleration; it keeps the measured entry-load envelope
approximately unchanged while spending about 1.09 t less propellant. It remains
a representative profile, not a vendor-published flight profile.

Measured with the per-tick headless harness (`measure_recovery_capture_node`)
on the committed 15 t configuration and the re-placed deck
**`25.532071, -88.534745`** (terrain-radial):

| quantity | 70→55 km (previous) | 45→30 km (current) |
| --- | ---: | ---: |
| nominal final reserve | 58.385 kg | **505.243 kg** |
| touchdown / vertical / lateral / tilt | 531.453 s / 1.387 m/s / 0.677 m/s / 0.312° | 532.922 s / 1.312 m/s / 0.948 m/s / 0.346° |
| target offset | 2.677 m | 6.534 m |
| entry-burn duration / propellant | 12.500 s / 11,239.02 kg | 11.313 s / **10,149.99 kg** |
| entry-burn net airspeed reduction | 445.93 m/s | 526.32 m/s |
| entry-burn ignition | 69.971 km, 2,679.29 m/s, 2.161° alignment | 44.969 km, 2,749.92 m/s, 0.118° alignment |
| entry-burn cutoff | 54.968 km, 2,233.37 m/s, 0.205° alignment | 29.981 km, 2,223.61 m/s, 0.059° alignment |
| peak dynamic pressure | 241.75 kPa at 16.643 km, Mach 4.761 | **251.17 kPa at 16.622 km, Mach 4.845** |
| peak load factor | 10.054 g at 16.643 km | **10.071 g at 16.622 km** |
| peak heat flux | 252.31 kW/m² at 23.540 km | **266.78 kW/m² at 23.542 km** |
| apogee | 165.869 km | 165.869 km |
| coast RCS draw through entry ignition | 352.089 kg | 360.333 kg |

The reserved coast-attitude, ignition-alignment and corridor-wiring laws are
unchanged. Entry peaks rise by 3.9 % (q), 0.2 % (g) and 5.7 % (heat) while
nominal reserve rises by 446.9 kg (8.7×). The peaks still exceed the borrowed
4 g / 50 kPa declaration; this change does not claim corridor compliance.

## Re-measured 5 × 5 capture grid

Same 25 m grid method as the previous sweep, re-centred on the re-placed deck
`25.532071, -88.534745`: `Δalong/down-track` from Starbase to the deck and
`Δcross` right of down-track, 42,000 fixed steps per node.

| Δalong \ Δcross | −50 | −25 | 0 | +25 | +50 |
| ---: | --- | --- | --- | --- | --- |
| −50 | Crash 0.0 kg | Crash 0.0 kg | Water 0.0 kg | **Landed 421.1 kg** | Crash 0.0 kg |
| −25 | Crash 0.0 kg | **Landed 590.6 kg** | **Landed 631.5 kg** | **Landed 501.9 kg** | Crash 0.0 kg |
| 0 | Crash 0.0 kg | **Landed 153.9 kg** | **Landed 505.2 kg** | **Landed 18.0 kg** | Crash 0.0 kg |
| +25 | Crash 0.0 kg | Crash 0.0 kg | Crash 0.0 kg | Crash 0.0 kg | Crash 0.0 kg |
| +50 | Crash 0.0 kg | Crash 0.0 kg | Crash 0.0 kg | Crash 0.0 kg | Water 0.0 kg |

- **7/25 nodes land**, versus 3/25 previously; **all seven land with positive
  reserve and a soft touchdown**. Reserves range **18.0–631.5 kg**; vertical
  speed 1.312–1.366 m/s, lateral speed 0.478–0.948 m/s, tilt 0.171–0.411°,
  target offset 2.322–17.955 m. Seven landings occupy a contiguous cross-track
  band `−25..+25 m` across along-track `−25..0 m`, plus `(−50,+25)`.
- Centre node: 505.243 kg reserve, T+532.922 s, 1.312 m/s vertical / 0.948 m/s
  lateral, 0.346° tilt, 6.534 m target offset, deck contact (not water).
- **20/25 nodes trigger the terminal alignment hold** (3.172–20.500 s,
  450.3–1,975.7 kg); the two held nodes at `(0,−25)` and `(0,+25)` still land
  with 153.9 kg and 18.0 kg after spending 450.3 kg and 635.1 kg. The other 18
  held nodes exhaust propellant and end non-landed with 0 kg (16 deck crashes,
  2 water crashes at `(−50,0)` and `(+50,+50)`).
- All 25 nodes share the same entry loads and entry-burn timing because those
  phases precede target-dependent terminal steering.

## Deck plane tangent to the sea-level datum

The old deck contact plane used the geocentric radial direction through the deck
centre. The collision ocean surface is the terrain source's radial sea-level
height, which varies with latitude because of the WGS-84 ellipsoid-to-mean-
sphere offset. Near the old 25.535° deck, the sea-level radius changes by about
**3.06 cm over a 13 m north–south displacement**. With zero deck freeboard and
the deck plane fixed at the centre radius, one side of the 25 m-radius deck
footprint sat below the local ocean surface by a few centimetres.

That is the measured mechanism behind the old `(0, -25)` failure: terminal
trace showed the contact point 0.039 m above the radial deck plane while
descending at 1.39 m/s, but the ocean surface at that latitude was higher than
the deck plane; the sea contact won by centimetres and the stage ended
`water_crash` with 53.7 kg still aboard.

**Fix.** `reference_frames::terrain_surface_normal_body_fixed` derives the local
outward normal from the radial height field's latitude/longitude gradient.
`anchor_recovery_decks` stores that body-fixed normal and its inertial rotation
on `RecoveryDeckAnchor`; `resolve_drone_ship_deck_contact` uses it as the deck
plane normal (radial fallback only for unanchored test decks). A domain test
pins the radial case, poleward/southward tilt from a lat-varying datum, and
non-finite fail-closed behavior. The deck centre still uses the authoritative
sea-level radial height; only the plane orientation follows the local surface.

## Off-nominal insertion plane correction

**Defect.** The `OrbitInsertion` completion predicate accepted a state whenever
`LowEarthOrbitTarget::matches_state` was true, whose inclination tolerance is
±2°. That band is much wider than the plane-trim tolerance (0.002 rad ≈
0.115°). A 0.5° off-nominal insertion therefore satisfied the completion
predicate immediately, switched the autopilot `Off`, and never lit the normal
node burn — the `plane_change_guidance` branch was unreachable for errors inside
the legacy acceptance tolerance.

**Fix.** The completion check now also requires
`plane_change_guidance(...).is_none()`, so `OrbitInsertion` remains active until
the plane error is inside the tighter trim tolerance. Nominal ascent plane error
is 3.5e-5 rad and still returns `None`, so nominal trajectories and baselines
are unchanged.

**Full fixed-pipeline regression** (`off_nominal_insertion_plane_burn_reaches_target_inclination`)
starts a circular 200 km orbit 0.5° off nominal at a node and runs the real
headless fixed pipeline:

- target inclination 25.845790°; final 25.739058°;
- remaining plane error **0.106732° = 0.001863 rad**, inside the 0.002 rad trim
  tolerance;
- final apsides 6,570.999 × 6,570.901 km (target radius 6,571.000 km);
- final mass 538,065.414 kg;
- autopilot leaves `OrbitInsertion` after the burn.

> Superseded 2026-12-29 by the alignment-gated plane burn: the same regression
> now reports remaining error 0.113697°, apsides 6,570.999 × 6,570.662 km,
> mass 538,241.089 kg. See
> [`2026-12-29-off-nominal-launch-insertion.md`](2026-12-29-off-nominal-launch-insertion.md).

**Trimmed-apsis measurement** (`trimmed_insertion_apsides_preserve_the_100m_target_deadband`)
starts a 200 km apoapsis / 160 km periapsis orbit and lets the apsides trim run
with the 100 m deadband: final apsides **6,570.998 × 6,570.913 km**, errors
**−2.175 m apoapsis / −87.009 m periapsis**, remaining plane error 0.000000°.

## Open-science dataset completion

All source downloads are gitignored under `assets/large_files/terrain/`; the
runtime packages were generated with the documented offline converters and
verified with `preprocess --check`.

- **KSC 3DEP** (`earth_regional_dem_ksc_3dep`): USGS 3DEP
  `USGS_1M_17_x53y317_FL_Peninsular_FDEM_2018_D19_DRRA.tif`, 360,994,972 bytes,
  SHA-256 `66ccf1c4473b75cfa2f21cc682b3ccaf5dc391eb3b26df1555c57777c16b95d7` (exact
  documented source). `normalize_ksc_3dep.py` wrote the 324×191 1 arc-second
  ellipsoidal raster SHA-256
  `0eb7cf2205b13e54727ef8fa8508f6e63ded13416704d8858a4ac11aae327d50`. The bake
  emitted 162 tiles (2,758,251 bytes, levels 9–13); probe 28.5721, −80.6480 =
  −28.779 m ellipsoidal; source RMSE 0.025 m / max 0.099 m over 45 samples;
  `preprocess --layer dem --check` accepts the root.
- **Papua Sentinel-2 imagery** (`earth_imagery_sentinel2_papua`): downloaded the
  four documented 2026-08-22 Sentinel-2B L2A TCI COGs for MGRS 54LTR/54LUR/
  54MTS/54MUS (289 + 274 + 267 + 263 MB). Their sorted source-file SHA-256
  aggregate is
  `2d3f5173c44895f714d427429eaa929852169318d48c29d3d8cc1b49f674df23`, matching the
  registry. `imagery_reproject_utm.py` produced a 11024×13269 equirectangular
  mosaic at 100.000 % coverage; `imagery_convert` wrote 5,009 tiles at levels
  8–12. The sorted runtime aggregate is
  `977f14594b871e0fdb0ead79a51bd0495d0564f58e52a127fcf7adedaf737d31`, matching
  the manifest; `preprocess --layer imagery --check` passes.
- **Regional DEM registry refresh.** Running `preprocess --layer dem --check`
  exposed seven regional DEM runtime hash strings that did not match the
  on-disk packages (Papua, KSC, Starbase, Vandenberg, Wallops, Kourou, Mahia).
  Every manifest's `source_sha256` matches the registry source hash and every
  one of the 5,257 Papua tiles (and the other region payloads) matches its
  manifest `payload_sha256`; only the aggregate runtime hashes in
  `earth_datasets_v1.ron` and the matching dataset notes were stale. They were
  refreshed to the verified on-disk aggregate hashes. All 11 DEM and 2 imagery
  registry entries then verify fresh. The offline raw downloads are excluded
  from `assets-android/` by `prepare_android_assets.sh` (previously they were
  staged and overflowed Gradle's 2 GB asset-compression heap); the rebuilt APK
  is 438 MB, 26 MB above the prior 412 MB APK for the new Sentinel/KSC tiles. A
  full `--check` still reports the presentation-only landcover, soil,
  surface-field and climate packages absent from this checkout; those are not
  flight inputs and were not in this scope.

## Verification

```text
cargo fmt --check                                      clean
git diff --check                                       clean
preprocess --layer dem --check                         11/11 datasets verified
preprocess --layer imagery --check                     2/2 datasets verified
full --lib suite (Android profile test binary)         1617 passed, 0 failed, 2 ignored
committed flight baselines                             unchanged / passing (inside full suite)
cargo_android.sh clippy --lib --tests --features dem   0 errors; 5 pre-existing test warnings
debug APK rebuilt                                      android/app/build/outputs/apk/debug/app-debug.apk (438 MB, SHA-256 5c23f2fb...db7f4c7)
```
