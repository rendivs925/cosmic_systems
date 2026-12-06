# Projection stability, shadow authority and atmosphere invariants — 2026-12-06

Scope: a rendering-correctness pass driven by the 0.3.37 device log and the
production quality gates. Only defects with a traceable cause were changed. No
visual claim is made: this host has no display, GPU profiler or adb.

## Device evidence (0.3.37, Solar mode)

`/sdcard/Android/media/com.rendivs925.cosmicsystems/cosmic_startup.log`

```text
entry: android_main (version 0.3.37, git 876a634)
entry: mode Solar
perf: fps=49.1 ... / 41.5 / 51.8 / 39.1 / 37.9
render: cameras=1 msaa_off=1 shadow_casters=0 cascades=0
```

Touch drag events were delivered continuously, so the `PreUpdate` input ordering
and the touch path are live on device. No 0.3.37 rocket run exists yet, so the
ETOPO1 ground and the pad co-rotation remain **unverified on device**.

## 1. Frame-rate-dependent near/far planes

`update_rocket_camera_projection` smoothed the perspective planes with

```rust
let lerp = 1.0 - (-2.0_f32 * 0.016).exp(); // ~60Hz
```

`0.016` is a hard-coded 60 Hz step. The device runs rocket mode at 7–13 fps in
the 0.3.36 log, so the per-frame fraction was applied 5–8× less often than
intended. For a first-order filter the effective time constant is
`1 / (rate * fps * 0.016)`: 0.5 s at 60 fps but **3.1 s at 9.7 fps**. During
ascent the far plane therefore trailed the geometric horizon
`sqrt(h * (2R + h))` by kilometres and sliced the curved Earth with the far
plane.

Fix: `exponential_smoothing_fraction(rate, dt) = 1 - exp(-rate * dt)` with
`PROJECTION_SMOOTHING_RATE_PER_S = 2.0`, which reproduces the old 60 Hz response
exactly and makes one 2 s interval converge identically at any frame rate.
`smooth_projection_planes` also floors the far target at `1.1 * near`, so the
two independently smoothed planes cannot invert the frustum during a mode
change. The old `far.clamp(proj.near * 1.1, far)` would have panicked if a new
target far plane ever fell below the smoothed near plane.

Tests:
- `projection_smoothing_is_independent_of_render_frame_rate` compares 120 steps
  at 1/60 s with 16 steps at 1/8 s over the same 2 s and matches the closed form
  `1 - e^-4` to 1e-4.
- `projection_planes_keep_far_beyond_near_during_a_mode_change` drives orbital
  to cockpit transitions and a pathological target.

## 2. Two owners for one shadow configuration

`android_presentation_defaults` inserted a `CascadeShadowConfig`
(2 cascades, first bound 350 m, max 8 km) on every `Added<DirectionalLight>`.
`setup_rocket_sun_light` also inserts one from `ROCKET_SHADOW_*` (2 cascades,
first bound 250 m, max 20 km). Only one `DirectionalLight` is ever spawned
(`rocket/environment.rs`); the solar map uses a shadowless `PointLight`. Which
config survived therefore depended on system order, and on Android the generic
insert silently replaced the rocket constants, leaving `ROCKET_SHADOW_*` as dead
code.

Fix: the generic Android pass no longer touches lights. It only applies
`Msaa::Off`, and the comment states that any future shadow-casting light must
declare its own config at spawn. `setup_rocket_sun_light` is now the single
authority for cascade count and distances on every platform.

## 3. Atmosphere physics invariants

The atmosphere is not a proxy sphere: the solar shell is a real sphere at the
true top-of-atmosphere radius (`optics.top_radius_m`), shaded by the same
single-scattering integral (`assets/shaders/sky_radiance.wgsl`) as the rocket sky
and the sea reflection. Earth's coefficients are the reference Bruneton values
(`5.802e-6, 13.558e-6, 33.100e-6 1/m` Rayleigh; `3.996e-6 1/m` Mie; ozone
`0.650e-6, 1.881e-6, 0.085e-6 1/m`).

Three guards were added in `rendering/sky.rs`:

- `scattering_phase_functions_are_normalised_over_the_sphere` numerically
  integrates the Rayleigh and Henyey–Greenstein phase functions over the sphere
  and requires unit normalization for `g = 0.0, 0.3, 0.8, -0.5`. A phase
  normalized to the wrong constant brightens or dims the whole sky uniformly,
  which is otherwise easy to mask with an exposure multiplier.
- `sky_shader_uses_the_normalised_phase_forms` pins the exact closed forms in
  the WGSL so the Rust oracle and the shader cannot drift apart.
- `earth_atmosphere_optics_are_physically_bounded` checks the 100 km shell, the
  ozone band inside it, the Mie asymmetry range, and the λ^-4 blue/red ratio
  (`33.100 / 5.802 = 5.71 ≈ (680/440)^4`).

## Validation

| Check | Result |
| --- | --- |
| `cargo fmt --check` | pass |
| Android clippy, `-D warnings` | pass |
| Full library, `--no-fail-fast` | **1326 passed, 7 failed, 2 ignored** |
| New tests | 5 |

The suite began at 1317 passed / 11 failed. Four tests hardcoded
`DEFAULT_EARTH_DEM_PATH` (ETOPO 2022 v3), which this checkout does not ship, so
they could never validate anything. They now resolve `resolved_earth_dem()`, the
same selection the runtime loads:

- `global_dem_shares_face_seam_samples`
- `global_dem_is_continuous_across_the_antimeridian_and_poles`
- `earth_source_without_a_package_has_no_tile_handle_and_missing_root_errors`
- `default_earth_source_adds_bounded_detail_over_the_eroded_dem_package`

All four pass against the shipped ETOPO1 CSDEM, so cube-face seams, the
antimeridian and both poles are now verified for the data actually rendered.

The remaining seven are data-bound: five need the Papua regional elevation
pyramid, one needs the regional imagery package, and
`earth_launch_site_weight_maps_stay_continuous_across_lods` needs a finer
coastal DEM. Its 46/255 step is the ETOPO1 1 arc-minute shoreline: the parent
LOD samples a different side of the coastal slope than the child. The weight law
itself is already smooth (`smoothstep` on height, moisture, slope and flow), so
this is not a hard-threshold bug and was not "fixed" by widening the tolerance
or blurring near-field detail.

## Percentile telemetry in the startup log

The reporter already computed p50/p95/p99 frame times, but only through
`bevy::log::info!`, which goes to logcat and is unreadable here. The Android
`perf:` line now carries `low_fps` (1 % low, from p99), `p95_ms` and `p99_ms`:

```text
perf: fps=12.1 low_fps=7.4 avg_ms=82.35 p95_ms=... p99_ms=... max_ms=96.03 ...
```

This separates a steadily slow frame from isolated stalls, which is required
before choosing between cloud-march cost, terrain fill and CPU upload spikes.

## Still unverified

- Rocket-mode ground/pad co-rotation and ETOPO1 residency (`elev`, `fallback`,
  `pkgs` in the terrain line) after 0.3.38/0.3.39.
- Touch orbit and pinch zoom in rocket mode (Solar-mode drag is confirmed).
- Visual horizon/clipping during ascent after the projection fix.
- Whether the 1 % low improves once adaptive cloud quality runs in rocket mode;
  the metric is now in the startup log.
- Shadow stability under camera motion. The cascade ownership is now single, but
  Bevy does not expose texel snapping, so shadow-map swimming cannot be
  eliminated from application code without a custom light/cascade pass.
