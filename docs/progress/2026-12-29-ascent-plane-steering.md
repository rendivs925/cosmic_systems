# 2026-12-29 — Ascent plane steering for off-nominal inclination targets

> Superseded by
> [`2026-12-29-ascent-plane-steering-gain-and-60deg.md`](2026-12-29-ascent-plane-steering-gain-and-60deg.md):
> steering gain raised to 2 (square-law decay) and verified at 28.5° and 60°.
> The unit-gain numbers below remain the historical baseline.

Follow-up to `2026-12-29-off-nominal-launch-insertion.md`. Scope: remove the
inherited out-of-plane velocity during ascent for targets above the launch
site's minimum inclination, so the 28.5° Starbase target reaches insertion in
the target plane without relying on an insertion plane-change burn. No
nominal/recovery ascent law, entry/recovery profile, atmosphere, propulsion,
or committed flight baseline was changed.

## Defect measured

The previous full fixed-pipeline run targeting 28.5° from Starbase entered
insertion at **27.791395°** (0.7086° low). The geometric launch heading points
thrust in the target plane, but the vehicle already carries the rotating
surface's eastward velocity. For a target inclination above the site's
geocentric latitude, that inherited velocity has an out-of-plane component
(about 86 m/s at Starbase/28.5°). Thrusting in the target plane preserved that
angular-momentum component; it was diluted by the final 7.8 km/s speed and left
the ~96 m/s insertion trim.

The earlier insertion fix corrected the residual after cutoff and remains the
fallback for any residual plane error above the 0.002 rad tolerance. This pass
corrects it during ascent.

## Fix

- **`domain::services::guidance::ascent::ascent_plane_steering_heading`**
  returns a horizontal thrust heading for the target plane, biased opposite the
  current out-of-plane velocity by `v_out / v_along` along the target-plane
  normal. With unit gain the out-of-plane velocity decays as along-track speed
  grows. The steering angle is capped at 10° so the early low-speed phase
  cannot command a large cross-range turn. A 1 m/s out-of-plane deadband leaves
  the nominal due-east heading exact; invalid/non-finite or forward-free
  geometry returns `None` and the caller keeps its previous heading.
- **Guidance adapter (`guidance_system`, `AutopilotMode::Ascent`)** uses the
  steering direction for both the gravity-turn pitch heading and the
  high-altitude radial-null horizontal direction, where the old code followed
  the current horizontal velocity and would otherwise preserve the residual.
- **Activation gate:** steering is enabled only when the target inclination
  exceeds the launch site's geocentric latitude by more than 0.25°. Minimum-
  inclination due-east launches (the committed nominal and recovery profile)
  keep the exact previous ascent law and baselines.

## Full-pipeline measurement

Command shape (Android aarch64 optimized test binary):

```sh
CARGO_MANIFEST_DIR=$PWD \
OFF_NOMINAL_TARGET_INCLINATION_DEG=28.5 \
OFF_NOMINAL_MAX_STEPS=125000 \
target/aarch64-linux-android/android/build/cosmic_systems/40c27c79d8460f70/out/cosmic_systems_wasm-40c27c79d8460f70 \
  measure_off_nominal_launch_to_orbit --ignored --nocapture
```

Result (`completed=true`, T+1,798.03 s, step 115,074):

| quantity | 2026-12-29 with steering | previous (insertion trim) |
| --- | ---: | ---: |
| insertion inclination (T+448.39 s) | **28.486919°** | 27.791395° |
| final inclination | **28.486932°** | 28.385624° |
| final inclination error | **0.013068° = 0.000228 rad** | 0.114376° = 0.001996 rad |
| final apsides | **6,572.065 × 6,571.266 km** | 6,579.398 × 6,567.267 km |
| final eccentricity | **0.000060760** | 0.000922796 |
| final mass | **23,809.280 kg** | 23,222.217 kg |
| completion time / step | **T+1,798.03 s / 115,074** | T+1,849.25 s / 118,352 |
| final autopilot / mission | `Off` / `Orbit` | `Off` / `Orbit` |
| peak ascent q / g / heat | 39.7583 kPa / 13.243 g / 17.5038 kW/m² | 39.7786 kPa / 13.326 g / 17.5327 kW/m² |

The final plane error is **9× inside** the 0.002 rad insertion tolerance and no
insertion plane-change burn is required. The circularization-only finish lands
within +1.065 km / +0.266 km of the 200 km apsides. Relative to the insertion-
trim result, completion is 51.2 s earlier with **+587.1 kg** more final mass.

## Regression tests

- `nominal_due_east_heading_has_no_plane_steering_bias` — due-east surface
  rotation lies in the target plane and returns no steering heading.
- `off_nominal_target_steers_opposite_the_inherited_out_of_plane_velocity` —
  off-nominal rotation produces a horizontal steering bias opposite the
  out-of-plane velocity within the 10° cap.
- `plane_steering_fails_closed_on_invalid_geometry` — non-finite, parallel, or
  radial inputs return no replacement direction.
- `ascent_plane_steering_only_runs_for_off_nominal_targets` — ECS guidance test
  proves a nominal site-latitude target keeps the existing horizontal steering
  even with a perturbation, while a +2° target applies cross-plane steering.

## Verification

```text
cargo fmt --check                                      clean
git diff --check                                       clean
full --lib suite (Android test binary)                 1625 passed, 0 failed, 3 ignored
cargo_android.sh clippy --lib --tests --features dem   0 errors; 5 pre-existing test warnings
committed flight baselines                             pass unchanged
debug APK rebuilt                                      438 MB, SHA-256 74afc537...257976c1
APK copied/scanned                                     /storage/emulated/0/Download/cosmic_systems_v0.3.42_ascent_plane.apk
```

**Device startup observation (2026-12-29 13:53 +0800).** The installed
`cosmic_systems_v0.3.42_ascent_plane.apk` launched (log header reports build
base `4a334c9`, the checkout HEAD when the APK was built), staged 14,070 shipped
assets, selected the Samsung Xclipse 550 Vulkan backend, entered Rocket mode
twice, and remained alive with no panic/fatal/error lines. The log covers
startup and mode entry only; no in-app flight result or visual frame is claimed.
