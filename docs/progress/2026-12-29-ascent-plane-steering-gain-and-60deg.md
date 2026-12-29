# 2026-12-29 — Ascent plane steering gain and 60° off-nominal flight

Follow-up to `2026-12-29-ascent-plane-steering.md`. Scope: tighten the ascent
cross-plane steering law after checking off-nominal targets beyond 28.5°.

## Defect measured

With unit steering gain (`-v_out/v_along` bias, 10° cap) the residual plane
error grew with target inclination above the launch site's minimum:

| target | insertion inclination (unit gain) | insertion error |
| ---: | ---: | ---: |
| 28.5° | 28.486919° | 0.013081° |
| 45° | 44.898922° | 0.101078° |
| 60° | 59.829908° | 0.170092° |

The 45° launch was just inside the 0.002 rad insertion tolerance and the 60°
launch exceeded it, relying on the insertion plane-trim fallback.

## Fix

`ASCENT_PLANE_STEERING_GAIN = 2.0`: the lateral bias is
`-2 · v_out / v_along` along the target-plane normal, still clamped to the same
10° cap, 1 m/s deadband, and off-nominal activation gate. Out-of-plane velocity
now decays with the inverse square of along-track speed instead of inversely.
Nominal due-east launches, recovery flight, and the insertion-trim fallback are
unchanged.

## Full-pipeline measurements

Command shape as in the previous note, with `OFF_NOMINAL_TARGET_INCLINATION_DEG`
set to the target and `OFF_NOMINAL_MAX_STEPS=125000`.

| quantity | 28.5° target | 60° target |
| --- | ---: | ---: |
| insertion step / time | 28,700 / T+448.44 s | 29,018 / T+453.41 s |
| insertion inclination / apoapsis | 28.498667° / 6,571.720 km | 59.971439° / 6,571.869 km |
| final inclination | **28.498681°** | **59.971447°** |
| final inclination error | **0.001319° = 0.0000230 rad** | **0.028553° = 0.000498 rad** |
| final apsides | **6,571.931 × 6,571.161 km** | **6,572.098 × 6,571.339 km** |
| final eccentricity | **0.000058638** | **0.000057770** |
| final mass | **23,795.714 kg** | **22,377.428 kg** |
| completion step / time | 115,000 / T+1,796.88 s | 118,165 / T+1,846.33 s |
| final mode / mission | `Off` / `Orbit` | `Off` / `Orbit` |
| peak ascent q / g / heat | 39.7641 kPa / 13.233 g / 17.4833 kW/m² | 39.7426 kPa / 14.196 g / 17.5196 kW/m² |

Both flights complete with **no insertion plane-change burn**. The 28.5° result
reduces the earlier unit-gain plane error from 0.013068° to 0.001319° (10×
better) at a 13.566 kg final-mass cost (23,809.280 → 23,795.714 kg); the 60°
launch is now inside tolerance without relying on the fallback.

## Verification

```text
cargo fmt --check                                      clean
git diff --check                                       clean
full --lib suite (Android test binary)                 1625 passed, 0 failed, 3 ignored
cargo_android.sh clippy --lib --tests --features dem   0 errors; 5 pre-existing test warnings
committed flight baselines                             pass unchanged
debug APK rebuilt                                      438 MB, SHA-256 b3872bea...f59f5ae25
APK copied/scanned                                     /storage/emulated/0/Download/cosmic_systems_v0.3.42_ascent_plane_gain2.apk
```

Changed files: `src/domain/services/guidance/ascent.rs`; documentation updates.
