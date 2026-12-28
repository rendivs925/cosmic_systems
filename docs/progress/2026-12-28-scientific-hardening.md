# 2026-12-28 — Scientific-correctness hardening sweep

> **Superseded for current recovery metrics (same day):** the later follow-up
> moved the entry burn to 45→30 km, re-placed the deck at
> `25.532071, -88.534745`, fixed the deck sea-level tangent plane and insertion
> plane completion, and completed KSC 3DEP / Sentinel-2 provision. The current
> 5 × 5 sweep is **7/25 Landed, all positive-soft**, centre reserve **505.2 kg**,
> peaks **10.07 g / 251.2 kPa**. See
> [`2026-12-28-recovery-margin-and-datasets.md`](2026-12-28-recovery-margin-and-datasets.md).
> The tables below remain the record of the first hardening sweep.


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
  Baikonur, Mahia), and the updated erosion pack. At this step KSC 3DEP
  remained unprovisioned (360 MB source not downloaded) and its test took the
  early return; it was provisioned in the same-day follow-up note above.

## Verification

```text
cargo fmt --check                                      clean
git diff --check                                       clean
full --lib suite (Android profile test binary)         1614 passed, 0 failed, 2 ignored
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

## Post-change capture-envelope and flight measurement sweep (2026-12-28)

The hardening changes had re-flown only the single deck regression. A per-tick
headless harness (`measure_recovery_capture_node`, ignored by default) was
added in `src/application/headless_scenario.rs` so the recovering stage's own
physics state is sampled every fixed tick rather than inferred from the
primary-only artifact. It records touchdown/reserve, entry peaks, entry-burn
gating and alignment, per-vehicle RCS draw, and terminal-alignment hold cost.
The harness requires `--features dem` and the Earth DEM payload.

Grid basis: 25 placements at `Δalong`, `Δcross ∈ {-50, -25, 0, +25, +50}` m
around the current verified deck `25.535328, -88.567121` (terrain-radial),
25 m spacing. `+along` is the local tangent direction from Starbase to the deck
(bearing ≈ 94.16°; ENU `E 0.99737, N -0.07250`), `+cross` is perpendicular to
the right of down-track (bearing ≈ 184.16°; ENU `E -0.07250, N -0.99737`).
Offsets use the terrain radial sphere (`R = 6,371,000 m`) and are normalized
back to terrain lat/lon. Each node flew 42,000 fixed steps (656.25 s) at 64 Hz.
The nominal node reproduced its final reserve, contact time, touchdown speeds,
entry peaks, RCS draw and entry-burn timing identically at the reported
precision in independent processes.

Capture results (`Landed` is the mission verdict; reserve is final stage-1
propellant):

| Δalong \ Δcross | −50 | −25 | 0 | +25 | +50 |
| ---: | --- | --- | --- | --- | --- |
| −50 | Crash 0.0 kg | Crash 0.0 kg | Crash 0.0 kg | Crash 0.0 kg | Crash 0.0 kg |
| −25 | Crash 0.0 kg | **Landed 0.0 kg** | **Landed 0.0 kg** | Crash 0.0 kg | Crash 0.0 kg |
| 0 | Crash 0.0 kg | Crash 53.7 kg | **Landed 58.4 kg** | Crash 0.0 kg | Crash 0.0 kg |
| +25 | Crash 0.0 kg | Crash 0.0 kg | Crash 0.0 kg | Crash 0.0 kg | Crash 0.0 kg |
| +50 | Crash 0.0 kg | Crash 0.0 kg | Crash 0.0 kg | Crash 0.0 kg | Crash 0.0 kg |

Reading it honestly:

- **3/25 nodes (12 %) end `Landed`; only the nominal centre (1/25, 4 %) has
  positive reserve and a soft touchdown inside the verified 0.5–2.5 m/s band.**
  Nominal: 1.386946 m/s vertical, 0.676612 m/s lateral, 0.312172° tilt,
  2.676944 m target offset, touchdown at 25.535351, −88.567194, **58.385132 kg**
  left at T+531.453 s.
- The two other `Landed` nodes, at (−25, −25) and (−25, 0), had **0.0 kg left**
  and touched down at 3.742 / 0.949 m/s and 3.430 / 0.195 m/s (vertical /
  lateral). Both pass the unchanged 5 m/s default touchdown criterion and gear
  energy check, but sit outside the verified soft-touchdown band and carry no
  reserve.
- **The legacy ~50 m × 50 m envelope and three-deck placement set are
  superseded.** With the aligned entry burn the only positive-margin node in
  this 25-point grid is the verified centre itself; both zero-reserve landings
  are 25 m neighbours up-track. No +along or +cross node lands.
- Of the 22 non-landed nodes, 21 ended with 0 kg propellant. The remaining node
  at (0, −25) ended non-landed while retaining 53.7 kg, at 13.211 m target
  offset, 1.389 m/s vertical, 1.110 m/s lateral and 0.075 rad/s body rate; it
  is recorded as the one non-propellant-exhaustion failure in this grid.

Nominal-node flight metrics:

| quantity | measured |
| --- | ---: |
| entry peak dynamic pressure | **241.75 kPa** at T+485.781 s, 16.643 km, Mach 4.761 |
| entry peak load factor (specific force) | **10.054 g** at T+485.781 s, 16.643 km |
| entry peak heat flux | 252.31 kW/m² at T+478.859 s, 23.540 km |
| entry-burn gate eligible → ignition | 439.953 → 439.969 s (0.015625 s wait) |
| entry-burn ignition | 69.971 km, 2,679.29 m/s, alignment 2.161°, 14,647.46 kg aboard |
| entry-burn cutoff | 54.968 km, 2,233.37 m/s, alignment 0.205°, 3,408.44 kg aboard |
| entry-burn duration / Δv / propellant | 12.50 s / 445.93 m/s / **11,239.02 kg** |
| apogee | 165.869 km |
| coast RCS draw (separation → entry ignition) | **352.089 kg** (total 353.073 kg) |
| terminal alignment error at 30 m | 8.103 m; propellant 911.075 kg; hold not triggered |
| final reserve / mass | **58.385 kg** / 25,649.743 kg |

- Entry peaks improved from the legacy 284.9 kPa / 11.51 g to **241.8 kPa /
  10.05 g**, but still exceed the declared 4 g / 50 kPa corridor by 2.5× / 4.8×.
  The peak occurs at T+485.781 s in the unpowered entry coast; heat flux
  remains inside 1 MW/m².
- The saturation-aware coast law cut RCS draw from 504.803 kg to **352.089 kg**
  (−152.7 kg, −30.3 %). The aligned entry burn now runs to the same 70→55 km
  altitude band and removes 445.9 m/s rather than the legacy net 287 m/s, but
  spends **11,239 kg** versus the legacy 10,255 kg. That extra entry-burn spend
  is the dominant reason nominal reserve fell from the legacy 625.553 kg to
  58.385 kg (landing burn from cutoff was 3,350.1 kg).
- The terminal-alignment hold was **not** triggered on the nominal node. It was
  triggered on **21/25** off-nominal nodes, lasting 4.203–10.593 s and costing
  557.1–1,061.2 kg of propellant; all 21 ended non-landed with 0 kg left. With
  only 58.4 kg nominal reserve, any alignment hold exhausts the landing budget.

## Remaining limits recorded in the audit

SC-01 retro correlation (no cited plume-freestream table), Mach-independent aero
coefficients, proprietary propulsion/material and RCS station/tank data, live
high-order coast integration, closed-form ascent targeting, rendezvous, full
post-impact buoyancy/sinking integration, and the 4 g / 50 kPa corridor
overshoot remain open as documented in `docs/scientific_correctness_audit.md`
(SC-79 and Recorded residuals). Device/visual verification remains unavailable
(no display/adb); APK artifact only.