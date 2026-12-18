# 2026-12-18 — Display-boundary reflection for the mirrored solar-inertial frame

Scope: close the remaining confirmed rendering-frame defect (D1). The domain
solar-inertial frame is the improper image of ICRF/J2000 (`det = -1`), so a
right-handed Bevy camera renders a horizontally mirrored image. The fix is one
render-boundary reflection of the final Core3d view. Physics, simulation state,
mesh winding, culling, lighting, and Core2d UI are unchanged.

## Mathematical reason

For an improper `M` mapping physical ICRF vectors to solar-inertial vectors and
a right-handed camera basis `(right, up, back)`, Bevy's `looking_at` constructs
`right_W = up_W × back_W = -M right_physical`. A physical point therefore lands
on screen at horizontal coordinate `-x_physical` while vertical and depth
coordinates stay correct. The complete rendered scene is therefore a pure
horizontal mirror of the physical view.

The correction applies `uv.x → 1 − uv.x` once to the final 3D view texture.
It is self-inverse, so the two reflections cancel. Reflecting after the 3D
scene has been rasterized avoids flipping triangle winding or face culling in
every material, and leaving Core2d outside the node keeps HUD text and controls
unmirrored.

## Implementation

- `assets/shaders/display_flip.wgsl` samples the view texture at
  `vec2(1.0 - in.uv.x, in.uv.y)`.
- `src/infrastructure/bevy_adapters/rendering/display_flip.rs` adds a Core3d
  render-graph node (`DisplayFlipNode`) between `Node3d::Tonemapping` and
  `Node3d::EndMainPassPostProcessing`, before the UI pass and
  `Node3d::Upscaling`. It uses `ViewTarget::post_process_write()` ping-pong
  textures, specializes on the view's main-texture format, and returns
  silently if the pipeline is not ready yet.
- `DisplayFlipPlugin` is registered once in `SharedSimulationPlugin`, so all
  three modes share the same display correction and Core2d UI cameras are
  excluded.
- The shader source test
  `infrastructure::bevy_adapters::rendering::display_flip::tests::display_flip_shader_reflects_only_horizontal_uv`
  checks horizontal reflection, vertical preservation, texture sampling, and
  the self-inverse `x -> 1 - x` identity.

## Verification status

Compiled and unit-tested on the Android aarch64 target. The new render node has
not been visually verified on a device: this host has no display and no adb, so
only `IMPLEMENTED` is claimed, not runtime/visual `VERIFIED`.

Device acceptance check still needed: render a known directional landmark or
star field from a pinned capture, confirm left/right matches physical
east/west, confirm HUD text and controls are not mirrored, and confirm no black
frame or culling/lighting regression from the post-process node.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
cargo_android.sh check --tests --features dem          clean (after removing unused test-only const warning)
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
display_flip filter                                    1 passed
full --lib suite                                       1503 passed, 7 failed, 1 ignored
scripts/validate_ephemeris.sh                          15 passed, 0 failed, 0 unverified
```

The 7 failures remain exactly the known missing terrain-payload tests.

## Changed files

- `assets/shaders/display_flip.wgsl` — horizontal texture reflection.
- `src/infrastructure/bevy_adapters/rendering/display_flip.rs` — Core3d node,
  plugin, pipeline, unit test.
- `src/infrastructure/bevy_adapters/rendering/mod.rs`,
  `src/application/plugins.rs` — plugin registration.
- `src/domain/services/reference_frames.rs`,
  `.opencode/skills/reference-frames-and-precision/SKILL.md`,
  `docs/scientific_correctness_audit.md` — convention and audit notes.
