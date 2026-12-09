# Rendering temporal stability and per-frame churn — 2026-12-09

Scope: shared rendering stability across solar, craft and rocket modes. Only
defects with a traceable code cause were changed. No visual claim is made here:
this host has no display, adb, or GPU profiler, so every visual statement below
still needs a device frame.

## Device evidence available

The latest device log (`39cf3ac`) starts Solar mode at 38–48 fps with
620 MB and `stalls=0` between terrain frames:

```text
entry: android_main (version 0.3.42, git 39cf3ac)
entry: mode Solar
perf: fps=47.8 low_fps=7.7 avg_ms=20.94 p95_ms=24.07 p99_ms=129.40 max_ms=250.00 stalls=8
perf: fps=44.2 low_fps=32.9 avg_ms=22.61 p95_ms=27.65 p99_ms=30.39 max_ms=25.31 stalls=0
```

The earlier 12 fps / 803 MB / `stalls=61` block in the same file is the previous
run, not this build. The ~3 s p95 freeze and the 2.5 fps cloud collapse from
`07bdb5d` are not present in the `39cf3ac` section.

No rocket-mode frame from `39cf3ac` exists yet, so the ground fixes below remain
unverified visually on device.

## Root causes fixed

### 1. Solar atmosphere shell used a previous-frame body pose

`update_atmosphere_shells` ran in `Update` and read `GlobalTransform`, which Bevy
only propagates in `PostUpdate`. A camera-relative solar map rebases every frame,
so the planet mesh was drawn at the new position while the shell's
`planet_center` uniform still described the old one. The glow and opacity
therefore shifted relative to the planet whenever the camera or body moved. The
system now runs in `PostUpdate` after `TransformSystems::Propagate`.

### 2. Atmosphere disappeared when the camera crossed the top of atmosphere

The shell material culled back faces. From outside, that keeps the near wall and
culls the far one, which is correct. From inside the shell (low orbit or a close
solar-map flyby) the only visible wall is back-facing, so the entire atmosphere
was culled away. The material now rasterizes both hemispheres and the shader
discards one wall: the near wall from outside, the far wall from inside. The
integral is still applied exactly once, and the atmosphere hands over
continuously at the boundary instead of blinking off.

### 3. Terrain cloud shadow was sampled at the morphed vertex position

The colour pass recovers a pre-morph position for albedo, layer and detail
fields, because the LOD morph moves the vertex radially. The cloud-shadow and
lightning calls used the morphed `world_position` instead. As the camera changed
distance the morph factor changed, so the shadow origin slid over the ground
while the surface texture stayed pinned; neighbouring LODs with different morph
factors also disagreed at their shared edge. Both calls now use the
reconstructed `texture_world`, the same position the albedo uses.

### 4. Cloud march dither was screen-anchored

`interleaved_gradient_noise(in.position.xy)` re-partitions the same cloud every
time the camera moves. That is the classic ray-march "boil" on thin cloud and
edges. The dither is now anchored to the body-fixed entry direction, which is
pinned to the density field, so each cloud cell keeps a stable quadrature phase.

### 5. Paused simulation still animated the sea and could re-budget clouds

Water advanced its wave phase from the wall clock regardless of
`SimulationTime::paused`; vegetation and clouds respected the wind gate but not a
pause. The adaptive cloud controller could also change the march sample count
while paused, which re-partitions the integral and steps the radiance. Water and
vegetation now freeze their phase while paused (vegetation keeps its frozen
amplitude instead of snapping upright), clouds keep their last phase, and the
cloud budget controller returns without adapting.

### 6. Presentation uniforms were rewritten every frame

Several systems wrote a uniform and forced an asset re-extraction even when the
value was identical:

- atmosphere shells: `material.params = params` every frame
- rocket sky dome: `sky_presentation.0` and the material every frame
- cloud decks: every field plus `sky`, `depth_bias` and `CloudShadow` every frame
- water: every field plus `sky` and the cloud shadow every frame
- planet reflections: the same two constant values every third wall-clock frame

Each now compares first and writes only on a real change. The planet-reflection
system no longer has a wall-clock cadence at all. This matters most in paused or
stationary scenes, and it removes the per-frame re-extraction that the
`stationary frame` requirement already forbids.

### 7. Solar/craft starfield lagged the camera by one frame

`update_starfield_position` read the camera `GlobalTransform` in `Update`, i.e.
the previous frame's pose, and placed the starfield there while the planet and
sky used the current pose. It now reads the camera `Transform`, which is the
current world pose for the root solar/craft cameras, so the stars do not swim
against the background.

## Validation

| Check | Result |
| --- | --- |
| `cargo fmt --check` | pass |
| Android clippy, `-D warnings` | pass |
| Full suite | **1406 passed, 7 known dataset/budget failures, 2 ignored** |

The seven failures are the same pre-existing dataset/budget cases: four Papua
payload/control-point tests, the imagery transect, the KSC weight-map continuity
test, and the prelaunch LOD assertion.

New or extended tests:

- `shell_keeps_one_wall_and_survives_an_interior_camera`
- `paused_simulation_cannot_change_the_cloud_sample_budget`
- `cloud_march_dither_is_world_anchored_not_screen_anchored`
- `terrain_material_binds_the_shared_cloud_field` now rejects sampling the
  morphed position
- the two vegetation clock tests now run with `SimulationTime` and still pin the
  frozen/pinned-clock behaviour

## Honest remaining limits

- **No device frame confirms any visual result in this pass.** The atmosphere
  interior handover, cloud dither stability and the cloud-shadow fix must be
  checked on the APK.
- **Terrain self-shadow is still baked once per patch at spawn** and refresh is
  deliberately disabled (`max_refreshes_per_frame: 0`). This prevents the old
  crawling dark edge, but a long time-warp or a patch streamed much later bakes
  against a different Sun angle. The blanket fix is a coherent async re-bake with
  a crossfade, not a per-patch refresh.
- **Terrain materials still carry the shared body frame per material.** The
  `planet_center`, `inertial_to_body` and tiling anchors are identical for every
  patch of a body, and at 1x rotation they change nearly every frame, so all
  terrain materials can be re-extracted. A global frame uniform would remove
  that; it is a larger material-layout change and is not done here.
- **The camera surface clearance is still a hard clamp** against the finest
  resident patch. A finer patch streaming in can move the clamp by more than a
  frame of motion.
- **Orbit ribbons rebuild a mesh when their view-dependent thickness changes by
  more than 5 %**, which is a periodic allocation during camera motion.
- **Screen-space contact occlusion remains view-dependent** on desktop; it is
  compiled out without a depth prepass and is not enabled on Android.
- No CPU/GPU frame-time measurement was taken. The log's `perf:` line is the only
  timing evidence available on this host.

## Follow-up: rocket-mode startup crash

The first `2c5a27a` device run aborted on every launch:

```text
entry: mode Rocket
PANIC: panicked at bevy_ecs-0.17.3/src/system/system_param.rs:392:5:
error[B0001]: Query<&mut Transform, (With<Starfield>, Without<FlightStarfield>)>
in system ...::update_starfield_position accesses component(s) Transform in a way
that conflicts with a previous system parameter.
```

The starfield fix above changed the camera query from `&GlobalTransform` to
`&Transform`, so both parameters of `update_starfield_position` accessed
`Transform` and Bevy's alias check rejected the system before the first frame.
The camera query now carries `Without<Starfield>` and the starfield query carries
`Without<CameraController>` / `Without<CraftCameraTag>`, which makes the pair
provably disjoint. `starfield_tracking_queries_do_not_alias_transform` builds an
`App` with a camera and a starfield, adds the system, and runs one update: it
panics with B0001 if the filters regress and passes with the fix.

Full suite after the fix: **1407 passed, 7 known dataset/budget failures, 2
ignored**; fmt and clippy clean.

## Cross-mode and cross-platform consistency

The crash fix and the presentation fixes are in shared code with no
`cfg(target_os)` or `cfg(target_arch)` around them, so solar, craft, rocket,
Android, desktop and wasm all execute the same logic. The remaining platform
`cfg`s in the touched files are deliberate quality tiers (shadow cascade count,
patch upload pacing, Android water-material sharing, Android vegetation caster
omission), not different behaviour.

The starfield is now consistent by construction:

- Solar and craft use `update_starfield_position`, registered by
  `SolarSystemModePlugin` and ordered after `apply_camera_transform` and
  `update_craft_camera`.
- Rocket uses `update_flight_starfield`, ordered after `apply_capture_pose`.
- Both read the current camera `Transform` (not the previous frame's
  `GlobalTransform`) and center the stars on the camera. The rocket system also
  scales the mesh into the flight far plane.
- `starfield_tracking_queries_do_not_alias_transform` and
  `flight_starfield_tracks_the_current_camera_pose` pin the two paths.

`update_planet_reflections` previously updated every 3 frames on native and every
6 on wasm from a wall-clock frame counter. It now uses the same change-driven
update on every platform.

Animated presentation follows one pause policy: cloud drift, water waves,
vegetation sway and the cloud sample budget all freeze while
`SimulationTime::paused` and resume from the frozen phase.

Full suite after the consistency pass: **1408 passed, 7 known dataset/budget
failures, 2 ignored**; fmt and clippy clean.
