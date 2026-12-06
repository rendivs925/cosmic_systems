# Terrain subsystem audit and streaming fix (0.3.40)

Scope: planetary ground and terrain only. Atmosphere, clouds, orbital
presentation, rocket physics, staging and telemetry are unchanged.

## 1. What already exists (audited, not replaced)

The checkout already contains the production terrain architecture the task
asks for. No second generator or cache was introduced.

| Concern | Owner |
| --- | --- |
| Six-face cube-sphere, patch identity, neighbour balance, stitch data | `src/domain/services/cube_sphere/` |
| Quadtree LOD, screen-space error, hysteresis, complete sibling groups | `cube_sphere/lod.rs` |
| Measured Earth DEM (ETOPO1 CSDEM v2, 2048 per face) | `dem_terrain_source.rs`, `assets/large_files/terrain/earth_etopo1_ice_surface_cs2048_v2.csdem` |
| Layered composition, sea-level guard, graded pads | `terrain_source/layered.rs`, `terrain_source/catalog.rs` |
| Deterministic erosion and hydrology tiles | `domain/services/erosion/` |
| Async streaming, budgets, cancellation, metrics | `infrastructure/bevy_adapters/terrain/streaming.rs` |
| Mesh/material upload, baked self-shadow, water cap | `infrastructure/bevy_adapters/terrain/render.rs` |
| Per-patch albedo/normal/biome maps | `terrain/surface/surface_maps.rs` |
| Deterministic layered PBR texture arrays | `terrain/surface/layers.rs` |
| Shader material, POM, detail, cloud shadow | `assets/shaders/terrain_surface.wgsl` |

Earth uses measured relief, not procedural continents. The procedural source is
only the explicit fallback when no measured package exists. The surface colour
authority is the shipped 8192×4096 Blue Marble albedo
(`assets/textures/planets/earth/albedo.png`), not the 192×96 HUD minimap.

## 2. Root cause of the "coarse, flat, popping" launch view

The 0.3.39 device log contains a rocket run (lines 317–416 of
`/sdcard/Android/media/com.rendivs925.cosmicsystems/cosmic_startup.log`).

```text
terrain: target=219 visible=2  blocked=219 resident=2  ... inflight=2 focus_lod=14 lods={0:2}
terrain: target=219 visible=25 blocked=207 ... inflight=2 focus_lod=14 lods={0:2,1:4,2:15,3:4}
...
terrain: target=219 visible=151 blocked=73 ... focus_lod=14 lods={...,10:21,11:12}
```

Two independent causes:

1. **Only two terrain bakes in flight.** `rocket_task_pool_options()` assigned
   25 % of logical cores to `AsyncComputeTaskPool`. The validation device has
   eight cores, so the terrain generator had two threads. A cold viewport has
   200+ requested patches and the near-field chain is fourteen levels deep
   (root → level 14). At two concurrent bakes the ground stayed on multi-km
   patches for tens of seconds after the pad was already visible.
2. **Scheduling preferred shallow levels over near refinement.** The ready
   chain is `level 0 → 1 → … → 14`; a group cannot publish until its parent
   publishes. `prioritize_generation_requests` sorted same-tier work by
   `anchor.level` ascending *before* distance, so every batch went to distant
   low-level cover and the level-14 group under the camera waited. The log
   confirms the symptom: `focus_lod=14` while `visible_lods` stopped at 11–12.

## 3. Fix shipped in 0.3.40

### 3.1 Async compute pool

`src/application/app_builder.rs`

- `percent: 0.25 → 0.5`, `min_threads: 1 → 2`, `max_threads: 6` unchanged.
- Eight-core device: 4 terrain workers instead of 2. Four-core device: 2.
- Render, IO and fixed simulation keep the other half of the cores.
- The regression test now asserts the measured minimum and documents why.

### 3.2 Near-focus generation priority

`src/infrastructure/bevy_adapters/terrain/streaming.rs`

Within one priority tier, work is ordered by
`angular_distance(anchor, focus_direction)` **before** `anchor.level`. Roots
still publish first (cold-start and partial-cover tests), a complete group that
replaces a published parent still outranks everything else, and the focused
parent still outranks broad viewport work. What changes is that the nearest
eligible group now refines before a far shallower one, so the near-field chain
advances level by level under the camera and then walks outward.

New test:
`streaming::tests::near_focus_refinement_outranks_far_shallow_groups`
(near level-3 group beats a far level-2 group that has the same tier).

## 4. Validation

| Check | Result |
| --- | --- |
| `cargo fmt --check` | pass |
| Android clippy, `-D warnings` | pass |
| Full library, `--no-fail-fast` | **1332 passed, 7 failed, 2 ignored** |
| New tests | 5 (`near_focus…`, `default_landscape_shadow…`, `ground_cloud_shadow…`, `vegetation_atlas_ships_mips…`, `sway_phase_is_evaluated…`) |

Six of the seven failures are data-bound: four payload tests
(`papua_near_datum_water…`, `papua_control_point…`, `papua_site_elevation…`,
`default_earth_source_grades…`) need the Papua regional elevation pyramid,
`coastal_transect_dem_and_imagery_agree` needs the global albedo/imagery
package, and `earth_launch_site_weight_maps_stay_continuous_across_lods` needs a
finer coastal DEM. Its 46/255 step is the ETOPO1 1 arc-minute shoreline, not a
threshold bug in the weight law. The seventh,
`papua_prelaunch_selects_and_requests_scatter_lods`, is not dataset-gated;
section 9 reproduces it with the shipped DEM.

## 5. What the next device run must show

Install 0.3.42, open **Fly a rocket**, and stay on the pad ~20 s before launch:

```text
terrain: ... inflight=4 ... focus_lod=14 lods={..., 13:..., 14:...}
```

- `inflight` should reach 4 on the eight-core device.
- `visible_lods` should reach 13–14 near the pad; previously it stopped at 11–12.
- `terrain_render: terrain_materials` should stay close to `patches`
  (the imagery material leak fix is in this build).
- `clouds: scale=` should fall below 1.0 within ~10 s.
- `perf: fps=… low_fps=… p95_ms=… p99_ms=…` is present for the 1 % low and
  frame-time spread.

## 6. Shadow restraint (0.3.41)

The ground could still show dark patches that move as the planet rotates. Two
multipliers were compounding on the direct-sun term:

- `TerrainOcclusionConfig::self_shadow_strength` was `1.0`, so a baked terrain
  shadow removed the entire direct beam. Rocket sky fill is only ~2.5 % of
  direct (`SKY_AMBIENT_FRACTION`), so shadowed ground rendered near black.
- The same config re-baked `2` visible patches per frame whenever the
  body-fixed Sun moved more than `0.02 rad`. Under rotation (especially time
  warp) that refreshed a 200-patch view over many seconds, so the dark edge
  visibly crawled across the ground independently of any object.
- `CLOUD_SHADOW_DIFFUSE_FLOOR` was `0.2`, and the terrain cloud shadow is
  another multiplier on the same direct term. A cloud over a terrain shadow
  reached ~8 % of the beam.

Changes:

- `max_refreshes_per_frame = 0`: each patch bakes once against the Sun at
  spawn. Re-spawning a patch re-bakes it, and over a normal flight the Sun
  moves a fraction of a degree, so the static bake is stable and accurate.
- `self_shadow_strength = 0.6`: a terrain shadow keeps 40 % of direct sun
  instead of 0 %, so it reads as shading rather than a black blotch.
- `CLOUD_SHADOW_DIFFUSE_FLOOR = 0.45`: an overcast column still dims the beam
  visibly but can no longer compound with terrain shadow into near-black.

Regression tests:
`render::tests::default_landscape_shadow_is_static_and_filled` and
`materials::tests::ground_cloud_shadow_keeps_a_readable_diffuse_floor`.

The pad and vehicle still cast real-time cascade shadows; that is the local,
object-attached cue the scene needs, and it is unchanged.

## 7. Foliage dark specks (0.3.42)

The remaining moving specks were vegetation, not ground shadow. Two independent
defects made them dark and animated:

- **The wind phase was evaluated in the wrong frame.** Both vegetation shaders
  computed `dot(base_world - planet_center, wind_direction)`, where `base_world`
  is planet-relative **inertial** and `wind_direction` is **body-fixed**. Earth's
  rotation alone therefore advanced the phase at
  `omega * radius * wind_spatial_frequency` — about 37 rad/s (5.9 Hz) at the
  surface with the committed `0.08 rad/m`. Every plant buzzed at several hertz
  even with the wind clock stationary. The shaders now receive the per-frame
  `inertial_to_body` rotation and compute the phase from the body-fixed position.
- **The foliage atlas had no mip chain and transparent texels were black.** The
  atlas is a 256² runtime image created with `Image::new`, which is single-level,
  while its sampler requests linear mip filtering. At a few kilometres a canopy
  therefore sampled individual leaf and gap texels; the gaps were `(0,0,0,0)`, so
  any filtered edge darkened toward black. The atlas now starts from white with
  zero coverage, ships a full mip chain via `mip_chain_rgba8`, and keeps every
  transparent texel's RGB white (alpha bleed). Near-field texels are unchanged.

Regression tests:
`surface::tests::vegetation_atlas_ships_mips_and_never_bleeds_black` and
`vegetation_material::tests::sway_phase_is_evaluated_in_the_body_frame`.
The atlas chain is 9 levels (256² to 1²) and adds ~0.35 MB, not a per-frame cost.
The sway rotation is resolved once per frame from the active terrain body; the
existing stationary-uniform test still proves the material is not re-uploaded
when nothing changed.

## 8. Remaining limitations (honest)

- **No device frame yet.** This host has no display, GPU profiler or adb. The
  streaming and foliage changes are code- and test-verified, not frame-verified.
  The 0.3.42 installer is
  `/storage/emulated/0/Download/cosmic_systems_v0.3.42_foliage_fix.apk`. After
  installing, confirm the `lods` line above, then check on the pad and in the
  chase view that foliage no longer buzzes at several hertz and that distant
  canopies do not break into dark specks. The device log will also expose a
  shader-layout error immediately if the new `inertial_to_body` uniform were
  wrong; none can be claimed until that run exists.
- **No high-resolution regional colour imagery shipped.** The Blue Marble
  overview is ~5 km/texel at the equator, so near-ground colour is refined by
  the per-patch 128² source maps and the layered PBR set, not by measured
  decametre imagery. The Papua Sentinel-2 manifest exists but its runtime tiles
  are absent from this checkout.
- **Erosion tiles are baked lazily** unless persisted `.ero` tiles are present;
  none ship today. The deterministic 2° tile cache is bounded (64 tiles).
- **The 8192×4096 global albedo is still loaded without a mip chain** (Bevy
  0.17's PNG loader has no mipmap setting). This can leave far-ground colour
  aliasing, but it is opaque colour noise, not the black cut-out specks fixed in
  section 7. Generating the chain at runtime costs ~44 MB of CPU memory on a
  device already near its application budget, so it still needs a measured
  aliasing frame before it is added.
- **Terrain mesh normals use a fixed 250 m sample distance** so shared edge
  vertices agree across LODs. Sub-250 m relief is carried by the 128² source
  normal map at 20 % weight and by the micro/near normal layers, not by the
  macro normal.
- **No cascade texel snapping** is exposed by Bevy 0.17; pad-structure shadows
  can still swim slightly. Terrain itself does not sample cascades; it uses the
  baked body-fixed occlusion map (a patch re-bakes when it respawns).
- The 1 arc-minute coastal DEM cannot resolve a 10 m shoreline; LOD material
  seams at the coast are data resolution, not a shader defect.

## 9. Why the prelaunch view still stops at LOD 12 (static repro)

The newest device log (`0.3.41`, 23:51) ends its rocket run with
`target=225 visible=164 blocked=76 resident=229 ... focus_lod=14` and
`lods={0: 1, …, 10: 20, 11: 15, 12: 4}`. No level-13/14 leaf is visible even
though every target is resident, so this is selection/accounting, not
generation throughput.

`streaming::tests::papua_prelaunch_selects_and_requests_scatter_lods` is the
same failure and is **not** dataset-gated: it uses the shipped ETOPO1 CSDEM and
the captured prelaunch chase camera. Instrumenting it produced:

- the projected-error traversal does insert the nadir chain through level 14,
  but it orders candidates by absolute projected pixels. A coarse root carries
  ~2.6e7 px of conservative curvature error while the near level-12 patch
  carries ~2.4e3 px, so the 236-leaf budget is spent on broad shallow cover.
- forcing the visible near chain ahead of that queue makes selection attempt
  the level-12 split, but `balanced_split_closure` then needs 8 splits at
  levels 7–12. Their 32 children reserve **39.8 MB**, because every patch at
  level ≥ 12 reserves `MAX_VEGETATION_MESH_BYTES` (~1 MiB) plus local surface
  maps.
- Selection already accounts 72.1 MB of the 80 MB Android budget at that point,
  so the split is rejected. A large share of that reservation is vegetation on
  water patches, even though the scatter gate rejects every site at or below the
  sea datum (the device line reports `water=148` of 216 patches).

Therefore the LOD-12 ceiling is a memory-accounting limit. Reaching level 13/14
needs a deliberate budget decision: charge vegetation only for patches that
sample land, lower the per-patch vegetation cap, or raise the Android streaming
budget. Each changes worst-case reservation and requires a device frame before
it can be claimed; none is applied in 0.3.42. The 0.3.40 near-focus generation
ordering remains correct and is still what gets resident work under the camera
first.
