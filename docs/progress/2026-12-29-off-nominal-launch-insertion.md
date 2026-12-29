# 2026-12-29 — Off-nominal launch-to-orbit verification and insertion plane-burn fixes

> Follow-up: [`2026-12-29-ascent-plane-steering.md`](2026-12-29-ascent-plane-steering.md)
> cancels the 0.7086° inherited cross-plane velocity during ascent. The
> 28.5° launch now enters insertion at 28.486919° and completes at 28.486932°
> with no plane burn; the flight result below is the insertion-trim baseline.

Follow-up to `2026-12-28-recovery-margin-and-datasets.md`. Scope: fly the
previously documented residual full launch-to-orbit off-nominal inclination
scenario through the real fixed pipeline and fix the insertion-plane defects it
exposed. No recovery, atmosphere, propulsion, or baseline trajectory laws were
changed.

## Scenario

The manual ignored harness `measure_off_nominal_launch_to_orbit` launches Falcon 9
from Starbase with target inclination **28.5°** (reachable northeast from the
site's 25.8458° geocentric latitude). It runs the production fixed pipeline from
liftoff through stage separation, ascent cutoff, coast, circularization, and
insertion completion. Set `OFF_NOMINAL_TARGET_INCLINATION_DEG` (default 28.5),
`OFF_NOMINAL_MAX_STEPS`, and optional `OFF_NOMINAL_TRACE=1` for the one-second
insertion trace. The existing synthetic 0.5° circular-orbit regression did not
exercise this because it started already at a node with the body pre-aligned to
the normal-burn attitude.

## Defects found and fixed

1. **Ascent open-loop heading leaves a residual plane error for a
   non-minimum-inclination target.** The 28.5° launch enters insertion at
   **27.7914°** (0.7086° / 96 m/s class plane error). The ascent still targets
   its launch plane correctly, but the inherited Earth-rotation velocity has an
   out-of-plane component for a target above the site's geocentric latitude.
   This remains an ascent-guidance residual; insertion plane trim now closes it.
2. **Plane burn lit from a prograde attitude.** The old branch immediately set
   full throttle while `attitude_from_direction(burn_direction)` was still a
   ~90° slew away. Off-axis thrust added energy/attitude error and left the
   orbit hyperbolic in the first full attempt. `plane_change_guidance` now
   returns the required burn direction even while `at_node = false`; the
   adapter pre-slews with the engine off (roll-preserving target), waits for
   the node window, and ignites only within a 2° thrust-axis alignment gate.
   Once lit, a 10° hold gate keeps a brief attitude transient from cutting the
   final-stage ignition and depleting its finite start budget.
3. **Circularization was preempted by the plane trim.** Apsides trimming now
   runs first (prograde circularization at apoapsis); only after the ellipse is
   circular does the plane branch pre-slew and light. The node window was
   widened from 0.02 rad to 0.05 rad so the pre-slew has time to finish before
   the node.
4. **J2 osculating drift relit the apsis trim and consumed the final upper-stage
   ignition.** After circularization stopped, the osculating periapsis drifted
   from 6571.370 km to 6570.893 km over ~4 s, crossing the 100 m deadband and
   causing a touch-up ignition. That used stage 2's third start and marked the
   engine `Depleted` on shutdown, leaving no start for the plane trim. A new
   `RocketAutopilot::insertion_apsides_trimmed` latch records the completed
   trim while the orbit is on target and the engine quiet, and suppresses
   subsequent negligible touch-up burns. It is also wired through relaunch,
   capture warm-start, replay (via autopilot snapshot), and mode handoffs.
5. **Plane burn tail could be mistaken for circularization.** A new
   `RocketAutopilot::insertion_plane_burn_active` flag keeps the running-engine
   latch scoped to the burn that owns it; the plane burn's shut-down tail holds
   attitude and throttle zero rather than starting a prograde/retro apsis burn.

## Full-pipeline measurement

Run on the Android `aarch64` optimized test binary, exact command shape:

```sh
CARGO_MANIFEST_DIR=$PWD \
OFF_NOMINAL_TARGET_INCLINATION_DEG=28.5 \
OFF_NOMINAL_MAX_STEPS=125000 \
target/aarch64-linux-android/android/build/cosmic_systems/40c27c79d8460f70/out/cosmic_systems_wasm-40c27c79d8460f70 \
  measure_off_nominal_launch_to_orbit --ignored --nocapture
```

Result (`completed=true`, T+1849.25 s, step 118,352):

| quantity | value |
| --- | ---: |
| target inclination | 28.500000° |
| insertion-entry time / inclination / apoapsis | T+448.281 s / 27.791395° / 6,572.125 km |
| final autopilot / mission | `Off` / `Orbit` |
| final inclination | **28.385624°** |
| final inclination error | **0.114376° = 0.001996 rad** (inside the 0.002 rad trim tolerance) |
| final apsides | **6,579.398 × 6,567.267 km** |
| final eccentricity | **0.000923** |
| final mass | **23,222.217 kg** |
| peak dynamic pressure / load / heat | 39.779 kPa / 13.326 g / 17.532 kW/m² (launch/ascent window) |

The plane trim reaches the 0.002 rad inclination stop inside the ±25 km apsis
acceptance band; the residual trim error and small apsis spread are recorded
rather than tuned away. The launch's 0.708° ascent plane residual is corrected
in flight (approximately 96 m/s class), and the upper stage completes the
final trim on its third permitted ignition.

## Regression tests

New/updated unit tests (Android test binary):

- `insertion_plane_burn_waits_for_thrust_axis_alignment` — misaligned stage
  commands zero throttle; aligned stage at the node commands full throttle.
- `insertion_plane_burn_continues_through_attitude_jitter` — a running plane
  burn stays lit through a 3° transient outside the 2° ignition gate.
- `insertion_circularizes_before_plane_trim` — elliptical insertion burns
  prograde first, not normal.
- `insertion_does_not_relight_apsis_trim_for_osculating_drift` — a 400 m
  osculating periapsis drift after the latch does not relight the engine.
- `plane_change_guidance_matches_the_classical_normal_burn` — updated to assert
  the burn direction is defined off-node for pre-slew while `at_node` remains
  false.
- `off_nominal_insertion_plane_burn_reaches_target_inclination` — full
  synthetic 0.5° regression now reports final inclination 25.732093°, error
  0.113697° = 0.001984 rad, apsides 6,570.999 × 6,570.662 km, mass 538,241.089 kg.
- `trimmed_insertion_apsides_preserve_the_100m_target_deadband` — unchanged:
  final 6,570.998 × 6,570.913 km, errors −2.175 m / −87.009 m.

## Verification

```text
cargo fmt --check                                      clean
git diff --check                                       clean
full --lib suite (Android test binary)                 1621 passed, 0 failed, 3 ignored
committed flight baselines                             passing unchanged (inside full suite)
cargo_android.sh clippy --lib --tests --features dem   0 errors; 5 pre-existing test warnings
debug APK rebuilt                                      438 MB, SHA-256 e88d613d...38b0017e
APK copied/scanned                                     /storage/emulated/0/Download/cosmic_systems_v0.3.42_off_nominal_insertion.apk
```
