# Wind-driven presentation motion paused (2026-12-07)

## Symptom

On the device the launch-pad view showed dark patches crawling across the
ground and foliage/above-ground detail in motion even when the vehicle and
camera were stationary. The user identified the wind as the cause.

## Root cause

Three presentation systems shared one advancing wind clock:

- `update_rocket_clouds` wrote `CloudParams::time_s`, which advects the 3D
  cloud noise and the weather map.
- `CloudShadow::for_deck` copies that field, so every terrain fragment's
  `cloud_shadow_visibility` march sampled the drifting deck. The ground cloud
  shadow therefore moved with the wind independently of the ground.
- `update_vegetation_material` wrote the same clock into the vegetation uniform,
  and the vertex shader displaced canopies by `sin(time * frequency)`.

This is physically plausible wind, but at the pad scale it reads as moving
shadows and moving objects. The shadow field is evaluated per fragment from the
same drifting 3D volume, so the effect cannot be removed by tuning shadow bias
or cascade range.

## Fix

New `WindMotion` resource in
`src/infrastructure/bevy_adapters/climate.rs`:

- Defaults to `animate: false`.
- `update_rocket_clouds` pins the presentation clock to `0.0` and therefore
  leaves the cloud density field, weather map, cloud shadow and lightning
  static.
- `update_vegetation_material` pins the sway clock to `0.0` and sets the sway
  amplitude to `0.0`, so foliage stands at its generated pose instead of
  holding a static lean that could jump when the measured wind sample changes.
- Measured wind direction/speed are still resolved and published. The
  body-fixed phase math, shader uniforms and material invalidation logic are
  unchanged, so `WindMotion { animate: true }` re-enables the previous
  behaviour for tuning or capture.

The vegetation shader still evaluates the body-fixed phase when animation is
enabled; the earlier Earth-rotation buzz fix is not reverted.

## Tests

- `wind_motion_is_frozen_by_default_even_when_time_advances` advances `Time`
  by five seconds and asserts both `time_s` and `wind_strength` stay zero, then
  enables `WindMotion` and asserts the uniform advances and carries the
  measured amplitude.
- `stationary_vegetation_uniform_is_not_rewritten` now runs with animation
  enabled so it still proves a changed measured wind reaches the material and
  an identical frame does not re-extract it.
- Existing `sway_phase_is_evaluated_in_the_body_frame` and
  `prepass_applies_the_same_wind_as_the_colour_pass` still cover the shader
  phase and depth-pass parity.

## Not changed

- Water wave animation is not wind-driven and is untouched.
- Directional-light shadows on the pad/vehicle remain real-time; their
  cascades are unchanged.
- No device frame yet. Verify after installing the rebuilt APK that the ground
  shadow is static while the vehicle and camera are stationary, and that
  foliage no longer sways.

## Follow-up: residual shadow motion (same day)

With wind frozen the device still showed moving ground shadows. Two remaining
sources were local to the real-time shadow path, not the wind:

1. **Cascade texel footprint.** The second Android cascade covered 20 km with a
   2048² map, so one shadow texel was ~10 m. The only cascade consumers are the
   pad, tower, vehicle and debris (terrain uses baked self-shadow), so that
   horizon-scale coverage bought nothing and stepped the static pad shadow by
   metres as the camera rotated. The cascades are now 150 m / 5 km on Android
   (7 cm / 2.4 m texels), with the same bounds on desktop.
2. **Transparent effect casters.** Engine plumes and lifecycle puffs were
   ordinary shadow casters. A moving alpha-blended plume therefore painted a
   hard moving patch on the pad and vehicle. Both spawns now carry
   `NotShadowCaster`; they still render and still receive light.

`shadow_cascades_stay_local_and_keep_a_small_texel_footprint` pins the 150 m /
5 km bounds and the ≤3 m coarse texel. Terrain itself remains outside the
cascade and keeps its baked self-shadow.

Still not device-frame verified. If a shadow edge still crawls when the camera
rotates, the remaining amount is Bevy's per-cascade texel snapping at the first
cascade (7 cm grid); it can only be removed by anchoring cascades away from the
camera, which Bevy 0.17 does not expose.
