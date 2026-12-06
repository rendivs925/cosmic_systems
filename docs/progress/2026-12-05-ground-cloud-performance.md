# Ground stability, cloud climate and render cost — 2026-12-05

Scope: the reported ground sliding, the mobile frame cost, and the procedural
cloud field. This is a static/headless gate plus an APK build; no device frame
was captured on this host.

## 1. Why the ground moved

Two independent timestamp/precision defects made the surface move relative to
the vehicle even when both were physically stationary.

**Fixed-step orientation vs interpolated vehicle.** The terrain, planet proxy,
cloud field and launch pad sampled `EphemerisSnapshot` directly. That snapshot
is evaluated once per fixed tick, while `RocketRenderState` interpolates between
ticks. At low frame rates the surface therefore advanced in whole physics steps
(~7.8 m at the equator per 1/60 s tick) while the rocket and camera moved
continuously. During surface-constrained states the rocket is rendered from the
newest tick, so the mismatch also flipped sign with the interpolation alpha.

Fix: `reference_frames::body_fixed_to_planet_inertial_rotation_at` rotates the
snapshot orientation about the body's own project-frame angular velocity to the
same presentation time as the vehicle. `PresentationBodyRotation` resolves that
pose once per frame; terrain, planet proxies, clouds, the launch pad, recovery
deck and camera clearance all consume it. Surface-constrained states resolve to
offset zero, matching `capture_render_state`.

**Per-vertex LOD morph.** The terrain vertex stage computed each vertex's morph
factor from its own distance to the camera. Every vertex changed its
parent-surface blend as the camera moved, so the surface deformed continuously
even when the camera was fixed relative to the ground. The fragment stage then
sampled its triplanar fields at that moving position, which also made the ground
texture appear to swim.

Fix:

- `TerrainSurfaceExtension::patch_center` carries one camera-relative patch
  centre. The vertex and prepass stages use the distance to that point, so a
  patch is rigid and only changes level as a whole. The existing skirt ring
  hides the shared-edge difference.
- The vertex stage writes the applied morph fraction into the unused blue
  vertex-colour channel. The fragment stage reconstructs the pre-morph position
  and samples all ground texture fields there, while lighting keeps the morphed
  surface. Albedo, layer, near-detail and POM coordinates no longer move with
  the LOD blend.
- `update_patch_transforms` also refreshes the material centre from the same
  body pose and render origin it just wrote to the transform.

**Reveal order.** `hide_cached_patch_mesh_system` can reveal cached descendants
after a LOD handoff. It ran after `update_patch_transforms`, so a newly revealed
patch kept its old transform for one frame. Hiding/revealing now runs before the
transform pass, so a patch is placed with the current pose before it is visible.

## 2. Render cost

| Change | Mechanism |
| --- | --- |
| Material leak fixed | `apply_terrain_imagery` replaced a patch material but only dropped the old handle. `Assets` keeps an asset until it is removed, so every imagery upgrade leaked one material (the 0.3.32 census read 196 materials for 52 patches). The old asset is now removed explicitly; the test asserts one material after an upgrade. |
| Cloud-shadow cadence | Terrain cloud-shadow uniforms advance at 10 Hz instead of every frame. The shadow edge moves a few metres per frame; the 0.25 m/s-scale upload saving is not a visible change. |
| Clear-column rejection | The cloud march returns before the primary loop when the entry and midpoint weather columns are clear. The ground shadow march returns before its six-step 3D march when neither the overhead nor sunward weather column has cloud. |
| Mobile sky budget | Android compiles the sky with 10 view / 5 sun samples instead of 16 / 8 through a `SKY_MOBILE` shader def. The integral is smooth; the terrain and cloud passes dominate the frame. |
| Adaptive cloud budget | `CloudQuality` scales the primary and sun march from the smoothed frame rate: below 24 fps for 2 s it drops 0.1 to a floor of 0.5; above 45 fps for 3 s it recovers 0.05 to 1.0. Density, extinction and lighting are unchanged. |
| Census | `terrain_render:` now reports `visible_patches`, `water`, `water_visible`, `terrain_materials` and `water_materials`, so the next device run separates cached assets from visible draws. |

The Android water-deck base remains 24 x 3 and the cirrus 16 x 3, with the
adaptive scale on top. The near-field terrain path (level-14 geometry, source
albedo/normal, layers, POM, per-patch water within 30 km) was not reduced.

## 3. Cloud field

The weather map was isotropic fBm with no latitude structure. It is now built
from:

- a synoptic envelope plus east-west-elongated octaves (fewer longitudinal than
  latitudinal cells), so systems form fronts and streets instead of isotropic
  speckle;
- a general-circulation band bias: wet equatorial trough, clear subtropical
  highs, cloudy mid-latitude storm track and thinner polar cover;
- a cloud-type bias that is cumuliform in the tropics and more stratiform in the
  subtropics, storm track and poles.

All three channels are still rank-equalised, so the measured cloud fraction
still selects exactly that share of the sky; the bias only decides where the
share sits. A test asserts storm-track cover exceeds subtropical cover and that
tropical convective vigour exceeds the subtropics.

Cloud placement, altitude and motion are unchanged in mechanism: the water deck
is 1.5-6 km, cirrus 8-9.6 km, both body-fixed and advected by the measured wind
through one shared density field. The same field drives the ground shadow, so
the shadow cannot drift away from the cloud.

## 4. Measured baseline

The 0.3.35 device run (Samsung Xclipse 550, 832x384 logical) is the baseline for
this pass. Rocket mode loaded 24 then 52 render patches:

```text
patches=24 ... water=24 terrain_materials=108 water_materials=2
perf: fps=12.3 avg_ms=81.37
patches=52 ... water=48 terrain_materials=196 water_materials=2
perf: fps=10.9 avg_ms=91.92
perf: fps=9.7  avg_ms=103.30
perf: fps=9.3  avg_ms=107.91
perf: fps=8.5  avg_ms=117.73
perf: fps=6.8  avg_ms=146.87
```

Two conclusions drove the fixes. `terrain_materials=196` for 52 patches is the
imagery leak, not a legitimate near-field need. The later samples fall after the
patch count is already constant, so the remaining decline is sustained-load
cost/thermal throttling plus the fixed cloud/sky/terrain fill, not more draws.

## 5. Validation
| Check | Result |
| --- | --- |
| `cargo fmt --check` | pass |
| `cargo clippy --features dem --target aarch64-linux-android --profile android -- -D warnings` | pass (only the pre-existing unused `async-trait`/`tokio` manifest warnings) |
| Full library, `--no-fail-fast` | **1305 passed, 20 failed, 2 ignored** |
| New tests | rigid presentation offset; absent-resource fallback; climate bands; clear-column rejection; prepass `patch_center`; one material after imagery upgrade |
| APK | `cosmic_systems_v0.3.36_ground_clouds.apk` (versionCode 336), installer opened |

All 20 failures are the missing Earth terrain/imagery payloads listed in the
telemetry and render notes; no failure names a changed render file.

## 6. Not verified here

No display or GPU profiler exists on this checkout. The frame-rate effect of the
material leak fix, clear-column rejection, sky budget and adaptive cloud scale
must be read from the next device log:

```text
perf: fps=... avg_ms=... stalls=...
terrain_render: patches=... visible_patches=... water=... water_visible=... terrain_materials=... water_materials=...
clouds: scale=... fps=... cloud step budget adapted to measured frame rate
```

Visual ground stability also needs a device frame or screen recording: the
static tests pin the pose mathematics, not the perceived absence of swimming.
