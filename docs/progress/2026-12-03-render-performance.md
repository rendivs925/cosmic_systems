# Rocket render performance — 2026-12-03

Scope: the 0.3.29 report that rocket mode ran at 6–8 fps while solar ran at
~50 fps, and that terrain/clouds/atmosphere appeared to re-render or shimmer.
No GPU capture tool is available on the Termux host; the before numbers are the
device startup-log FPS samples.

## Evidence before the change

From `cosmic_startup.log` on 0.3.29:

```text
perf: fps=7.9 avg_ms=125.79 ...
perf: fps=8.3 avg_ms=120.03 ...
perf: fps=6.4 avg_ms=156.46 ...
terrain: target=219 visible=145 blocked=93 resident=194 backlog=2 mib=55.3/80.0 inflight=2 focus_lod=14 ...
```

Two facts drove the change:

1. **The Android cloud cap was incomplete.** The water deck was capped to
   32 view x 4 sun steps, but the cirrus veil still used its desktop 40 x 3
   march. The mobile build therefore paid for two near-equal full-screen
   ray marches (248 samples/pixel) even though the water deck had been reduced.
2. The terrain target was 219 leaves with 93 not yet published. Hysteresis was
   0.2 and up to six patch uploads were admitted per frame, which encourages
   visible refinement churn and upload stalls.

## Changes

| Area | Change |
| --- | --- |
| Water cloud deck (Android) | 32 x 4 -> **24 x 3** density samples/pixel |
| Cirrus veil (Android) | 40 x 3 -> **16 x 3**, multi-scatter octaves kept at 2 |
| Cloud telemetry | startup log now records each layer's step budget |
| Terrain LOD | Android hysteresis 0.2 -> **0.3** to hold split/merge decisions |
| Terrain uploads | Android upload budget 6 -> **3** patches/frame to bound frame stalls |
| Cloud layer order | Latched with a 750 m hysteresis band so the transparent depth-bias cannot flip around the cirrus base |
| Near-field quality guard | Terrain local surfaces, imagery, layers, POM and coastal water shading are unchanged near the camera; only far LOD/material sharing is reduced |
| Terrain LOD distance | Android caps far patches at level 12/10/8/6 by distance; near field keeps level 14 |
| Far terrain cutoff | Android culls refined patches beyond 400 km; levels 0-5 stay as a coarse fallback |
| Water materials | Android shares the water material only beyond 30 km; near water keeps its per-patch occlusion/shallow shading |
| Bloom | Android removes the inherited full-screen Bloom pass from the rocket scene camera |
| Vegetation shadows | Android drops the vegetation shadow-caster pass; the canopy still receives |
| Shadow cascades | Android 4 -> 2 cascades |
| Render census | Android logs `terrain_render: patches= children= water= materials=` every 5 s |

Files:

- `src/infrastructure/bevy_adapters/rendering/materials.rs`
- `src/infrastructure/bevy_adapters/rocket/planet.rs`
- `src/infrastructure/bevy_adapters/terrain/streaming.rs`
- `src/infrastructure/bevy_adapters/terrain/render.rs`
- `src/application/app_builder.rs` (Earth J2 default, previous commit)

The cloud sample count is now 72 + 48 = **120** per pixel instead of
32x4 + 40x3 = **248**, a 52% reduction while keeping the cirrus veil and its
multi-scatter octaves.

## Validation

| Check | Result |
| --- | --- |
| `cargo fmt --check` | PASS |
| `cargo clippy --features dem --target aarch64-linux-android --profile android -- -D warnings` | PASS |
| `cloud_step_budget_caps_both_layers` | PASS |
| `rocket::planet` | 14 passed |
| `rendering::materials` | 9 passed |
| `viewport_error_traversal_distributes_detail_across_the_visible_surface` | PASS |
| Full library, `--no-fail-fast` | **1301 passed, 20 failed, 2 ignored** |

The 20 failures are the missing Earth terrain/imagery payloads (including
`papua_prelaunch_selects_and_requests_scatter_lods`), not render code.

## Device status

APK **0.3.30** (`cosmic_systems_v0.3.30_render_perf.apk`) is built and the
installer was opened. The startup log will now include lines such as:

```text
clouds: Low steps=24x3 scatter_octaves=3
clouds: Cirrus steps=12x2 scatter_octaves=1
```

The next device run must compare `perf:` samples against the 6.4–8.3 fps
baseline. If rocket mode remains below ~20 fps, the next isolated experiment is
a half-resolution cloud pass (same sample count per pixel, quarter the pixels)
or disabling the cirrus layer entirely on phones, not another blind global
quality reduction.

## Still open

- Terrain scheduling still admits 219 target leaves; the near-camera level-14
  regression test forbids a hard global cap at 180. Any further reduction must
  reserve near-camera refinement explicitly.
- Vegetation is a shadow caster on close patches; if the next profile shows the
  shadow pass, gate vegetation shadows on Android.
- Atmosphere in rocket mode is a single analytic sky dome; it is not a raymarch
  pass. A visual flicker there is more likely cloud/sky sorting than fill cost.

## Follow-up — 2026-12-05

The next pass found and fixed a material-asset leak behind the census growth
(`terrain_materials` reached 196 for 52 patches), reduced the mobile sky march,
throttled terrain cloud-shadow uploads, added clear-column rejection to both the
cloud and ground-shadow marches, added an adaptive cloud step budget, and fixed
the ground's presentation timestamp and per-patch LOD morph. Details and the new
test counts are in
[`2026-12-05-ground-cloud-performance.md`](2026-12-05-ground-cloud-performance.md).
