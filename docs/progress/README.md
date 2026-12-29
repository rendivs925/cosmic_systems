# Project status

Current as of `c43e98d` (2026-12-01, version 0.3.19).

**2026-12-29 Android shipped-asset manifest:** the device startup log showed
staging reporting 6 missing raw acquisition rasters and never writing its
completion marker. `build.rs` now derives the Android manifest from the packaged
`assets-android/` tree (14,064 shipped files + 37 preload textures, 0 missing)
instead of the source `assets/` tree, so staging completes and is not repeated
on every launch. Details:
[`2026-12-29-android-shipped-asset-manifest.md`](2026-12-29-android-shipped-asset-manifest.md).

**2026-12-29 ascent plane steering gain and 60° flight:** raising the
cross-plane steering bias to square-law decay (`gain = 2`) brings a 28.5°
Starbase launch to **28.498681°** (0.001319° = 0.0000230 rad error) and a 60°
launch to **59.971447°** (0.028553° = 0.000498 rad error), both completing at
6,571.9×6,571.2 km with no insertion plane burn. The earlier 28.5° unit-gain
result is superseded. Details:
[`2026-12-29-ascent-plane-steering-gain-and-60deg.md`](2026-12-29-ascent-plane-steering-gain-and-60deg.md).

**2026-12-29 ascent plane steering (initial unit-gain result, superseded above):** off-nominal ascent guidance now cancels
the rotating surface velocity's out-of-plane component during the ascent burn
instead of leaving it for insertion trim. The gated 28.5° Starbase launch
enters insertion at **28.486919°** and finishes at **28.486932°** (0.013068° =
0.000228 rad error, 9× inside the 0.002 rad tolerance) with apsides **6,572.065
× 6,571.266 km** in **23,809.280 kg** at T+1,798.03 s, with no plane-change
burn. Nominal due-east launches and the verified recovery deck track are
unchanged (gate threshold 0.25° above site geocentric latitude). Details:
[`2026-12-29-ascent-plane-steering.md`](2026-12-29-ascent-plane-steering.md).

**2026-12-29 off-nominal launch-to-orbit and insertion fixes:** the previously
unflown full off-nominal launch residual was executed through the fixed
pipeline (Starbase, 28.5° target). It exposed and fixed four insertion-plane
defects: plane burn ignited from a prograde attitude before slewing; the plane
branch preempted apoapsis circularization; J2 osculating drift relit the apsis
trim and consumed the stage 2 ignition budget; and a running plane burn could
cut on a brief attitude transient. The pass now completes insertion at
**28.385624°** (0.114376° / 0.001996 rad error), apsides **6,579.398 ×
6,567.267 km**, final mass 23,222.217 kg at T+1,849.25 s. The launch still
enters insertion 0.7086° low and the plane trim corrects it in flight. Details,
root causes and regression tests:
[`2026-12-29-off-nominal-launch-insertion.md`](2026-12-29-off-nominal-launch-insertion.md).

**2026-12-28 earlier scientific-correctness hardening and flight sweep (superseded below):** entry-burn
ignition now waits for 5° retrograde alignment, coast attitude uses saturation-aware
braking, the 4 g / 50 kPa corridor law is wired into `EntryDescent`, terminal
alignment holds above the deck, splashdown records water-entry semantics,
insertion deadband is 100 m with off-nominal plane change, terrain payload
datum handling and fixtures were corrected, and the Falcon guide was date-pinned.
The post-change 5 × 5 deck sweep around `25.535328, -88.567121` records 3/25
`Landed`, only the nominal centre with positive reserve (58.4 kg); entry peaks
fall to 10.05 g / 241.8 kPa (still above the declared corridor) and coast RCS
falls to 352.1 kg. Full method and tables are in
[`2026-12-28-scientific-hardening.md`](2026-12-28-scientific-hardening.md);
the audit entry is SC-79.

**2026-12-28 recovery-margin, insertion and dataset follow-up:** moved the
downrange entry burn to the representative 45→30 km band and re-placed the deck
at `25.532071, -88.534745`, raising nominal reserve from 58.4 kg to **505.2 kg**
while entry peaks stayed close (10.07 g / 251.2 kPa vs 10.05 g / 241.8 kPa).
The new 5 × 5 sweep lands **7/25**, all with positive reserve and a soft
touchdown (18.0–631.5 kg); 18 nodes still fail after terminal-hold propellant
exhaustion. Fixed the deck's sea-level tangent-plane normal (the ~3 cm datum
mismatch that stole the old `(0,−25)` deck touchdown) and the insertion
completion predicate that skipped off-nominal plane trims; added a
full-pipeline off-nominal plane regression (0.5°→0.1067°) and measured the
100 m apsides deadband (−2.2 m / −87.0 m). Provisioned KSC 3DEP and Papua
Sentinel-2 and refreshed seven stale regional DEM hashes; all DEM and imagery
registry checks verify fresh. Method and measurements:
[`2026-12-28-recovery-margin-and-datasets.md`](2026-12-28-recovery-margin-and-datasets.md).

**2026-12-02 telemetry correctness pass:** pad G-load, speed frames, staged
delta-v, open-orbit periapsis, MSL/AGL datums, flow angles and the blackout
threshold were corrected. Evidence and test counts are in
[`2026-12-02-telemetry-correctness.md`](2026-12-02-telemetry-correctness.md).

**2026-12-03 rocket render performance:** the Android water and cirrus cloud
budgets are both capped, terrain hysteresis and upload admission were adjusted,
and 0.3.30 is built for device measurement. See
[`2026-12-03-render-performance.md`](2026-12-03-render-performance.md).

**2026-12-05 ground stability and cloud climate:** the terrain now shares the
vehicle's presentation orientation, the LOD morph is per-patch and texture
fields sample the pre-morph position, the imagery material leak is fixed, clear
columns skip the cloud/shadow marches, the mobile sky budget is reduced, and the
weather map carries latitude bands and east-west systems. See
[`2026-12-05-ground-cloud-performance.md`](2026-12-05-ground-cloud-performance.md).

**2026-12-06 measured terrain and mobile input:** the device was running
procedural terrain because the preferred ETOPO 2022 DEM and geoid were absent;
the runtime now falls back to the verified shipped ETOPO1 CSDEM. Restart/Cam
presses are delivered before their consumers, touch drag/pinch now controls the
camera, frame statistics are shared by every mode so adaptive cloud quality
runs, and the cloud profile gained stratocumulus and wispy bases. See
[`2026-12-06-ground-sync-input-datasets.md`](2026-12-06-ground-sync-input-datasets.md).

**2026-12-06 projection, shadow and atmosphere gates:** a 0.3.37 Solar-mode run
confirmed on-device touch delivery. The flight camera's near/far smoothing was
frame-rate dependent and lagged the geometric horizon at 7–13 fps; it now uses a
true exponential response. Android's generic shadow insert silently replaced the
rocket cascade config; the rocket light is now the single authority. Scattering
phase normalization and Earth optics bounds are pinned by tests. See
[`2026-12-06-projection-shadow-atmosphere-gates.md`](2026-12-06-projection-shadow-atmosphere-gates.md).

**2026-12-06 terrain audit and streaming fix:** the 0.3.39 rocket log showed only
two terrain bakes in flight on an eight-core device and a scheduler that
preferred distant shallow cover over the near-field chain, so `focus_lod=14`
never reached the visible set. The async pool is now half the cores and the
generation order is nearest-focus first within a tier. The audit also records
what the existing cube-sphere/DEM/erosion/LOD/material pipeline already owns and
which visual and dataset limits remain. The same audit's section 9 reproduces
the persistent `focus_lod=14`/visible-LOD-12 gap with the shipped DEM and shows
it is the 80 MB streaming budget's vegetation reservation, not generation
speed. See
[`2026-12-06-terrain-overhaul-audit.md`](2026-12-06-terrain-overhaul-audit.md).

**2026-12-07 wind motion paused:** wind-driven cloud advection, ground cloud
shadows, foliage sway and lightning shared one presentation clock and read on
the device as moving shadows and above-ground motion. `WindMotion` now defaults
to paused: cloud and vegetation clocks stay at zero and the foliage amplitude is
zero, while measured wind, body-fixed phase math and shader uniforms remain.
Two tests cover the frozen default and explicit re-enable. Follow-up: the local
shadow cascades were reduced from 20 km to 5 km (150 m first cascade) and
transparent plume/vapour effects no longer cast shadows, removing the remaining
large-texel stepping and moving hard patches. See
[`2026-12-07-wind-motion-paused.md`](2026-12-07-wind-motion-paused.md).

**2026-12-07 camera inertial lag:** the whole scene drifting with no input came
from exterior camera offsets being smoothed in the inertial frame while the
planet rotates the target at ~465 m/s. Free/Surface/Orbital now store their
position offset in the planet body frame (orientation stays render-frame), so
smoothing has a stationary target; Chase/Cockpit still use the vehicle attitude.
A regression test proves planet rotation moves the offset and touchdown
attitude does not. See
[`2026-12-07-camera-inertial-lag.md`](2026-12-07-camera-inertial-lag.md).

**2026-12-09 rendering temporal stability:** fixed the solar atmosphere shell's
one-frame body pose, its disappearance inside the top-of-atmosphere radius, the
terrain cloud shadow sliding at the morphed position, screen-anchored cloud
march boil, paused water/cloud animation, starfield camera lag, and per-frame
uniform re-extraction. See
[`2026-12-09-rendering-temporal-stability.md`](2026-12-09-rendering-temporal-stability.md).

**2026-12-09 ephemeris time authority:** the LSK parser no longer skips the
1972-JAN-1 leap-second entry, TDB-to-UTC now selects the active leap-second
interval (below 1e-6 s round-trip error at each tested boundary), and Mercury's PCK
nutation table is merged into the physical body so repeated loads can no longer
silently drop the 2e-5 rad correction. See
[`2026-12-09-ephemeris-time-authority.md`](2026-12-09-ephemeris-time-authority.md).

**2026-12-09 orbital mechanics audit:** corrected the bi-elliptic transfer
duration, open-conic mean anomaly, lowering-transfer phase classification,
reflected-frame RAAN/argument of periapsis, and the debug trajectory
reconstruction. Also fixed the body-relative patched-conics stop radius,
prediction start-epoch provenance, hyperbolic ascent cutoff, and the duplicate
gravitational constant. See
[`2026-12-09-orbital-mechanics-audit.md`](2026-12-09-orbital-mechanics-audit.md).

**2026-12-10 ephemeris accuracy gate:** the JPL Horizons comparison is no longer
skipped, so `cargo test` fails on a time-scale or frame regression instead of
passing silently. `scripts/validate_ephemeris.sh` runs the 13 recorded
Horizons/CSPICE cases (translations, orientation, launch site, and the J2,
third-body and conic-family acceleration cases) and prints their residuals
(Earth/SSB 30.52 m against a 100 m budget, KSC 0.479 m against 1 m). The new
inclined-pole test found that **Mars did not rotate at all**: its two-coefficient
`BODY499_PM` was discarded by ANISE's parser, leaving the planet frozen at W = 0
and 176.63° out of phase. The Mars sanitizer now pads the polynomial, which is
what NAIF defines for an omitted coefficient. The same pass made an automatic
stop on ephemeris-coverage exhaustion distinguishable from an operator pause
(`PauseReason`). See
[`2026-12-10-ephemeris-validation.md`](2026-12-10-ephemeris-validation.md).

**2026-12-11 orbital consumer audit:** the flight force model and integrator were
re-audited and found sound; the confirmed defects were in the consumers. The
equatorial element singularity now quotes the longitude of periapsis instead of
a zero RAAN/AOP pair (the old pair reconstructed 11,083 km from the state), the
open-conic surface classifier uses `r_p = h²/(μ(1+e))` for hyperbolic and
parabolic impacts, the terrain-map history/predicted ground track uses the
kernel body-fixed orientation at each sample time instead of the legacy catalog
spin, a parabolic state reports an infinite semi-major axis, and a near-parabolic
bound prediction is capped at ten local periods instead of sampling a
multi-year period with multi-day chords. The same pass made the long-arc
inertial frame explicit, rejected interior spherical-harmonic evaluation,
removed the unused inertial latitude/longitude fields, made the circularization
delta-v signed and tangential, pinned the production-cadence energy and
angular-momentum bound, added an independent six-hour J2 trajectory
reference (4.0e-6 m half-step convergence), added an Earth-Moon-Sun trajectory
reference from JPL Horizons DE441 vectors (8.4e-5 m half-step convergence),
and made the flight orbit prediction integrate the selected force model through
the same acceleration composition as flight. Patched-conic body selection now
follows the declared Laplace sphere of influence. See
[`2026-12-11-orbital-consumer-audit.md`](2026-12-11-orbital-consumer-audit.md).

**2026-12-12 maneuver node (MVP 6.2):** the pure-domain trajectory module gained
a maneuver-node value object with the six planned directions, body-relative
direction resolution (including a moving central body), and a patched-conic
post-burn prediction that rejects an undefined normal frame instead of
fabricating one. The rocket-dynamics module also gained the pure payload release
handoff (partial MVP 5.4), the maneuver node gained the waiting/open/overdue
burn-window cue (partial MVP 6.4), and `simulation_time` gained the pure
hazard-capped time-warp gate (partial MVP 6.5). The maneuver state is now a
validated, serializable `ManeuverPlan` (partial MVP 6.3), and the profile has
RON persistence with an atomic write, `.bak` backup and corrupt-save recovery
(partial MVP 7.1/7.2). The settings object gained control sensitivity and
pause-on-focus-loss fields with validation (partial MVP 7.3). See
[`2026-12-12-maneuver-node.md`](2026-12-12-maneuver-node.md).

**2026-12-08 terrain preprocessing:** erosion/hydrology tiles for all eight
launch regions now ship as a read-only pack, and rendered cover at LOD 9 and
below uses the preprocessed measured base instead of simulating the eroded
raster. Mesh preparation and lake depth follow the same policy, so whole-planet
cover no longer constructs erosion tiles. See
[`2026-12-08-terrain-preprocessing.md`](2026-12-08-terrain-preprocessing.md).

**2026-12-07 terrain ground and shoreline overhaul:** the ocean cap now clips
mixed triangles at the waterline instead of painting whole coarse water wedges
across land; humid lowlands no longer become a planet-wide sand band; a bounded
32² source-derived albedo tier covers LOD 5–10; the globe albedo samples from
the body direction and ships a mip chain; and open-ocean patches no longer
reserve an unbuildable vegetation mesh. The 7 remaining test failures are the
same dataset/budget failures as before. See
[`2026-12-07-terrain-ground-rendering-overhaul.md`](2026-12-07-terrain-ground-rendering-overhaul.md).

**2026-12-06 player command authority:** the MVP change gained its pure
command-ownership layer: direct, assisted and autopilot modes each resolve one
owner per axis (throttle, pitch, yaw, roll, RCS X/Y/Z), non-owner proposals are
ignored, partial assists can return one axis to the player, and owner values are
range/NaN validated before the actuator pipeline. A new arbitration set now runs
between guidance and control, defaulting to autopilot so existing flights are
unchanged while player/assist proposals can override owned axes. Desktop flight
input now drives throttle/attitude proposals and cycles flight mode with
rebindable keys. Thirty-two unit tests cover the policy, arbitration, input,
assist proposals, the command boundary, the HUD control row, camera binding and
deployment feedback. See
[`2026-12-06-command-authority.md`](2026-12-06-command-authority.md).

**2026-12-07 Earth MVP missions:** the four-mission mission chain now ships as
RON data (`reach_space`, `achieve_orbit`, `deploy_satellite`,
`recover_capsule`) with validated ids, earlier-only prerequisites, progressive
part allowlists and next-mission unlocks. The domain catalog answers
`is_unlocked`/`available`; the application loader fails fast on missing or
invalid data. Six tests pin the order, invalid catalogs, part consistency and
objective shapes. A pure evaluator (`MissionSnapshot` →
`evaluate_objective`/`evaluate_mission`) turns authoritative altitude, orbit,
payload and recovery measurements into pass/fail results, rejecting non-finite
state; six more tests cover each objective. `MissionRun` adds the attempt
lifecycle and debrief record, and `RocketMissionRuntime` wires telemetry, orbit,
touchdown and crash state into rewards, unlocks, the HUD objective row and the
event feed. See
[`2026-12-07-mission-catalog.md`](2026-12-07-mission-catalog.md) and
[`2026-12-07-mission-runtime.md`](2026-12-07-mission-runtime.md).

## Where the project is

A single Rust + Bevy simulator with three modes over one shared domain. The
45-task planetary-realism programme in [`MASTER_ROADMAP.md`](MASTER_ROADMAP.md)
is closed: every task has a requirement, tests, and a named frame or
measurement. Current work is the OpenSpec change
[`planetary-realism-next`](../../openspec/changes/planetary-realism-next/tasks.md).

## Current work

| Lane | State |
| --- | --- |
| 1. Solar-map atmosphere shells | Implemented; static gate passed |
| 2. Android shadow parity | Implemented; static gate passed; device check pending |
| 3. Storms and lightning | Implemented; static gate passed; storm frame pending |
| 4. Cloud lighting (single/multi phase split) | Implemented; the temporal history pass is blocked on a render-graph node |
| 5. Ground contact occlusion | Implemented; static gate passed; device frame and frame-time check pending |

No lane is marked verified until a device frame or log line exists. The exact
acceptance step for each is in the task list.

Static gate at `95d4283`: `cargo fmt --check` and
`cargo clippy --target aarch64-linux-android --all-targets --features dem` pass.
Shader imports, uniform layouts and the lightning deck guard have tests. The
library suite is blocked here by the missing
`assets/large_files/terrain/earth_etopo2022_30s_ice_surface_cs2048_v3.csdem`
payload, which is a dataset gap, not a code failure.

## What is verified

- **Flight:** ascent, LEO insertion, staging, entry and the re-placed downrange
  deck landing are regression-locked with recorded summary values; the
  2026-12-28 5 × 5 sweep records the current bounded capture window.
- **Rendering:** the ten-scene matrix in [`visual_matrix.json`](visual_matrix.json)
  passes on the reference capture path. [`VISUAL_EVIDENCE.md`](VISUAL_EVIDENCE.md)
  records the commit for every frame.
- **Science:** ephemerides, frames and time scales are documented in
  [`../scientific_solar_system_fidelity.md`](../scientific_solar_system_fidelity.md);
  known approximations are in
  [`../scientific_correctness_audit.md`](../scientific_correctness_audit.md).
- **Performance:** measured baselines and the machine are in
  [`PERFORMANCE_BASELINES.md`](PERFORMANCE_BASELINES.md). A performance claim
  without a row there is not a measured claim.

## What is not verified here

This checkout is the Android/Termux host (`aarch64-linux-android`) with no
display and no adb. Native windowed modes cannot run; visual checks require an
APK install and the startup log. Tests that read `assets/large_files/terrain/`
fail when the payload is absent — a missing dataset, not a code regression.

## Evidence

- Counts and open defects: [`DASHBOARD.md`](DASHBOARD.md)
- Task acceptance detail: [`MASTER_ROADMAP.md`](MASTER_ROADMAP.md)
- Frames and their commits: [`VISUAL_EVIDENCE.md`](VISUAL_EVIDENCE.md)
- Timings: [`PERFORMANCE_BASELINES.md`](PERFORMANCE_BASELINES.md)
- Task to requirement mapping and requirement gaps: [`OPENSPEC_MAP.md`](OPENSPEC_MAP.md)

The narrative recovery journal that produced the closed programme is archived at
[`../archive/legacy/progress-journal-2026-11-14.md`](../archive/legacy/progress-journal-2026-11-14.md).
