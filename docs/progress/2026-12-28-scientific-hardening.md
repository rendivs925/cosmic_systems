# 2026-12-28 — Scientific-correctness hardening sweep

Scope: entry/recovery guidance, terminal alignment, splashdown semantics,
orbital insertion deadband/plane-change capability, terrain datum consistency,
provenance, pre-1972 UTC handling, and missing fixtures. Planetary-realism and
game-MVP OpenSpec lanes were not touched.

## Completed changes

- Entry burn ignition interlock: `EntryBurnSequence::advance` waits for the
  thrust axis to be within 5° of retrograde (`max_ignition_attitude_error_rad`);
  regression pins the measured 135° off-retrograde condition refusing ignition
  and aligned ignition latching.
- Saturation-aware coast attitude law: `control::coast_attitude_torque` with
  the derived deadband `max(0.5°, ω_db²/(2α))`, gated to unpowered
  `EntryDescent` coast below 100 Pa. Regression covers settling, deadband
  shutdown, full-authority braking and non-finite fail-closed.
- Corridor wiring: `reentry_corridor_exceeded` plus the existing enhanced bank
  law now runs in the downrange `EntryDescent` lane during coast, rolled about
  the retrograde air-relative axis. The ballistic 15 t flight still exceeds the
  declared 4 g / 50 kPa limits; this is wiring, not corridor compliance.
- Terminal alignment gate: holds above the 25 m deck footprint below 30 m
  altitude and climbs if below 20 m so off-nominal arrivals cannot glide under
  the deck. Re-flown deck regression placement moved from
  `25.53904, -88.40209` to the re-verified `25.535328, -88.567121` (old deck
  was ~16.5 km off the new entry track) and still lands inside the unchanged
  touchdown speed bands.
- `splashdown::SplashdownImpact`: displaced volume, projected area, buoyancy,
  entry drag, buoyancy state, equilibrium submerged fraction and terminal sink
  speed recorded on the splashdown event/telemetry with representative seawater
  density (1025 kg/m³) and bluff-cylinder Cd (1.0). Event semantics only; no
  post-impact 6-DOF fluid integration.
- Insertion apsis deadband tightened from 1,000 m to 100 m; off-nominal plane
  change implemented via `guidance::plane_change_guidance` (classical
  `2 v sin(Δi/2)` normal burn at the node, 0.002 rad tolerance) and wired into
  `OrbitInsertion`; nominal path is inside tolerance so committed baselines are
  unchanged.
- Real terrain datum defect fixed: `TileElevationSource` adds the base
  `radial_datum_offset_m` to WGS-84 ellipsoidal payload samples (previously
  ~6.8 km mismatch with the global authority in the mean-radius datum);
  `ErodedTerrainSource` delegates the offset; `erosion_bake` constructs the same
  WGS-84 datum as runtime and the shipped standard erosion pack was rebaked for
  signature `f4e24cf292dc8d87` (124 tiles, 8.3 MiB).
- Near-camera LOD selection now projects camera altitude against the local
  terrain datum radius (`radius_m + radial_datum_offset_m`). The scatter unit
  test uses a 512 MiB selection budget because the 80 MiB Android budget
  saturates at LOD 12 on the vegetated coastal patch; production budgets are
  unchanged.
- SC-06 pinned Falcon User's Guide v8 (March 2025, publication 2025-03) at
  `https://assets.spacex.com/falcon-users-guide-2025-05-09.pdf`, SHA-256
  `5fdc438528365ccebb7910171f7a8a368a162bdf8a7c1e086be382d3fd7cdb48`;
  representative-only groups remain marked `Representative`.
- Pre-1972 UTC remains fail-closed with a documented LSK-start reason and a
  regression test; no modern leap-second offset is extrapolated.
- Provisional fixtures provisioned under gitignored `assets/large_files/terrain/`:
  EGM2008 0.5° geoid, Blue Marble 8192x4096 overview, ETOPO 2022 CSDEM
  (reconstructed from public ERDDAP 30s surface on a 4-sample grid; hashes
  `df4b950f…` normalized/`74b84acc…` CSDEM, documented deviation), eight
  regional NASADEM pyramids (Papua, KSC, Starbase, Vandenberg, Wallops, Kourou,
  Baikonur, Mahia), and the updated erosion pack. KSC 3DEP remains
  unprovisioned (360 MB source not downloaded); its test keeps its early return.

## Verification

```text
cargo fmt --check                                      clean
git diff --check                                       clean
full --lib suite (Android profile test binary)         1614 passed, 0 failed, 1 ignored
committed flight baselines                             unchanged / passing (inside full suite)
cargo_android.sh clippy --lib --tests --features dem   0 errors; 5 pre-existing test warnings
debug APK rebuilt                                      android/app/build/outputs/apk/debug/app-debug.apk (412 MB)
```

Test binary:
`target/aarch64-linux-android/android/build/cosmic_systems/40c27c79d8460f70/out/cosmic_systems_wasm-40c27c79d8460f70`
run with `LD_LIBRARY_PATH=/data/data/com.termux/files/usr/lib CARGO_MANIFEST_DIR=$PWD`.

The earlier 7 failures were the missing terrain payload/Papua/overview/scatter
fixtures plus the now-exposed stale probe assertions and non-camera datum
placement; all are resolved and the count rose from 1598 passing to 1614 passing.

## Remaining limits recorded in the audit

SC-01 retro correlation (no cited plume-freestream table), Mach-independent aero
coefficients, proprietary propulsion/material and RCS station/tank data, live
high-order coast integration, closed-form ascent targeting, rendezvous, full
post-impact buoyancy/sinking integration, and the 4 g / 50 kPa corridor
overshoot remain open as documented in `docs/scientific_correctness_audit.md`
(SC-79 and Recorded residuals). Device/visual verification remains unavailable
(no display/adb); APK artifact only.
