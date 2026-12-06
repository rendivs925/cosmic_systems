# Ground sync, measured terrain, mobile input and cloud profile — 2026-12-06

Scope: the device report that the ground still looked detached from the launch
site, that Restart and camera controls did nothing, and that the ground and
clouds looked synthetic. Evidence is the 0.3.36 startup log plus unit tests; no
display or GPU profiler exists on this host.

## 1. Why the ground was synthetic on device

The 0.3.36 log reported, for the whole session:

```text
terrain: ... elev=0 fallback=0.00 pkgs=0 ...
```

`pkgs` is the elevation-package count, not the imagery count. It means the
runtime never loaded a measured Earth DEM and silently used
`ProceduralTerrainSource`. The launch pad was therefore anchored to the real
KSC coordinate while the ground under it was a synthetic surface — visually
"not in sync with the launch site" even though both presentation transforms
were correct.

The cause was a hardcoded preference:

- `DEFAULT_EARTH_DEM_PATH` names
  `earth_etopo2022_30s_ice_surface_cs2048_v3.csdem`;
- `EarthTerrainSource::new` also requires
  `earth_egm2008_geoid_0p5deg_i16cm.raw` for that path;
- neither file is shipped in this checkout, while the verified ETOPO1
  `earth_etopo1_ice_surface_cs2048_v2.csdem` **is**.

`EarthTerrainSource::new` now resolves a selection:

1. ETOPO 2022 CSDEM + EGM2008 geoid, when both exist;
2. ETOPO1 v2 CSDEM, loaded without a geoid because its heights are EGM96
   orthometric and zero is sea level;
3. ETOPO 2022 CSDEM alone, measured relief without the sea-level shift;
4. procedural fallback only when no measured package exists.

The shipped v2 file's SHA-256
`5402d634be8c4ac3897eab53c3f60ee213000752f26bb426ba9c22fdafe60c83` matches the
verified `earth_datasets_v1.ron` registry entry. The Android merger already
packages it; no asset was invented or synthesised. The erosion namespace now
includes the selected file and whether a geoid was applied, so cached tiles
cannot mix data authorities. Headless terrain identity reads the same selection.

## 2. Launch pad versus terrain: verified, not adjusted

The pad is placed at `body_to_inertial * p_body - render_origin`; a patch mesh is
baked at spawn and moved by
`R * (B_spawn * p - o_spawn) + (R * o_spawn - o)`, which reduces to the same
expression. A new test,
`launch_pad_and_baked_terrain_share_one_presentation_pose`, drives an arbitrary
body rotation plus a render-origin rebase and asserts the two paths agree to
2 nm. The remaining visible mismatch was the procedural ground, not the pad
transform. The shared `PresentationBodyRotation` is still the only timestamp for
terrain, pad, planet proxy, clouds, recovery deck and camera clearance.

## 3. Restart and camera buttons

The Android panel synthesises `ButtonInput<KeyCode>` presses. It ran in `Update`
with no ordering against the consumers, so a synthesized `just_pressed` could be
cleared or consumed before `handle_relaunch_input_system` or
`handle_rocket_camera_input` observed it. `sync_keys` now runs in `PreUpdate`
after `UiSystems::Focus`, which is itself after Bevy's input systems. The press
therefore survives for the whole `Update` frame and every consumer sees it.

There was no touch camera at all: nothing read `Touches`. Added
`handle_touch_camera_input`:

- one-finger drag outside the control bar switches to the free orbit at a
  chase-like distance and applies yaw/pitch;
- two-finger pinch scales the orbit distance;
- `CameraTouchGuard` publishes the laid-out Android control-bar height so a
  gesture that starts on a button never moves the camera.

## 4. Why cloud quality never adapted

`update_cloud_quality` compares `PerformanceStats::fps_smoothed` against 24/45
fps, but `update_performance_stats` was registered only in
`SolarSystemModePlugin`. Rocket mode left `fps_smoothed` at its 60.0 default, so
the adaptation branch could never run. The performance systems now live in
`SharedSimulationPlugin`; the cloud scale line is also mirrored into the Android
startup log as `clouds: scale=... fps=...`.

## 5. Cloud profile

The field already used the Nubis/HZD structure: Perlin-Worley base, Worley
detail erosion, a three-channel weather map (coverage / convection / type),
wind-aligned streets and a physical scattering integral. Two weak points were
corrected:

- the vertical profile blended only stratus and cumulus, leaving the middle of
  the type range without a distinct shape. It now blends stratus,
  stratocumulus and cumulus.
- the detail erosion was stronger at the top than at the base. It is now
  inverted at the base, so cloud bottoms are fibrous and translucent while the
  upper body stays compact, the HZD/Nubis recommendation.

## 6. Validation

| Check | Result |
| --- | --- |
| `cargo fmt --check` | pass |
| `cargo clippy --features dem --target aarch64-linux-android --profile android -- -D warnings` | pass |
| Full library, `--no-fail-fast` | **1317 passed, 11 failed, 2 ignored** |
| New tests | measured DEM selection; pad/terrain pose equality; cloud profile regimes |

The 11 remaining failures all require payloads this checkout does not ship:
ETOPO 2022 v3, the EGM2008 geoid file, the Papua regional elevation pyramid and
its imagery. They are missing data, not changed code. The earlier 20-failure
count fell because the app can now use the verified ETOPO1 package.

## 7. What the next device run must show

```text
terrain: ... elev=<nonzero> fallback=0.00 pkgs=0 ...
clouds: scale=<below 1.0> fps=<measured>
```

`pkgs=0` is expected: the regional elevation pyramid is absent. `elev` must be
nonzero and `fallback` zero or near zero, proving the ETOPO1 CSDEM is resident.
Restart and Cam must respond to a single tap; a drag above the control bar must
orbit and a pinch must zoom. Visual ground/pad alignment still needs a screen
recording: this host has no display.
