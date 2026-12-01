---
name: planetary-rendering-presentation
description: Use when changing planet, SPICE/DE ephemeris presentation, terrain, atmosphere, ocean, cloud, camera, HUD, render origin, materials, meshes, or presentation synchronization in Cosmic Systems.
---

# Planetary Rendering And Presentation

Apply this skill to visuals and cameras. Rendering visualizes authoritative
simulation; it does not define it.

## Existing Authorities

- `src/infrastructure/bevy_adapters/rocket/planet.rs`: rocket-mode celestial presentation proxies and bound-planet fallback globe.
- `src/infrastructure/bevy_adapters/terrain/render.rs` and `assets/shaders/terrain_surface.wgsl`: terrain render entities, render origin, mesh/material presentation.
- `src/infrastructure/bevy_adapters/rocket/presentation.rs`: fixed-state capture and render interpolation.
- `src/infrastructure/bevy_adapters/rocket/camera.rs` and camera adapters: flight camera behaviour.
- `src/infrastructure/bevy_adapters/rocket/environment.rs`, material/texture factories, and presentation UI modules.
- `src/infrastructure/bevy_adapters/physical_scale.rs`: authoritative
  meter/display conversion resource; `planet_systems.rs` applies it to the solar
  map. Physical f64 frame conversion remains in
  `src/domain/services/reference_frames.rs`.
- `EphemerisSnapshot` is the shared DE440/PCK-derived source for celestial
  transforms, Sun direction, orbit paths, and camera targets.

Read these before adding a renderer, camera coordinate conversion, planet proxy,
material loader, or terrain visual fallback. Preserve the shared solar authority
while rocket mode hides solar-scale presentation and uses flight-frame proxies.

## Simulation/Presentation Boundary

```text
authoritative f64 simulation state
  -> reference-frame/render-origin conversion
  -> camera-relative f32 render state
  -> Transform, mesh, material, light, atmosphere, UI
```

- `Transform`, `GlobalTransform`, mesh vertices, camera pose, and shaders are
  never physics/collision/terrain authority.
- Convert large positions through the infrastructure `PhysicalScale` and
  `RenderOrigin`; do not put huge absolute coordinates into `f32` transforms.
- Render interpolation may smooth fixed snapshots but must not write back to
  authoritative rocket/celestial state.
- A rocket camera follows physical orientation; it does not steer the vehicle.
- Planet, Moon, Sun, light, and orbit-ribbon presentation must sample one
  evaluated ephemeris epoch. Do not mix a kernel state with a wall-clock orbit
  transform, artistic light orbit, or separately propagated display position.

## Visual Systems

- Terrain rendering consumes ready streamed geometry. It does not resample terrain
  height, run erosion, or choose collision data.
- The inner bound-planet globe is a presentation fallback beneath streamed terrain,
  not a full-planet terrain substitute or collision model.
- Keep terrain, ocean, atmosphere, clouds, lighting, and UI independent systems.
  Atmosphere and ocean must not mutate terrain geometry.
- Use geometry for macro/medium form. Use material/shader detail for grain, small
  rocks, normal variation, colour, roughness, and other micro detail.
- Keep material blending continuous from physical/environmental inputs. Preserve
  triplanar terrain projection where appropriate to avoid cube-sphere seams.
- Reuse asset handles and factory/configuration paths. Do not scatter asset paths
  or reload the same asset in unrelated systems.
- Rebase f64 barycentric state against the selected render origin before the
  final f32 conversion. Never place an absolute DE/SPICE-scale position in a
  `Transform`.

## Camera Rules

- Support orbital, chase, cockpit, surface, free, map, and debug behaviour by
  extending reusable camera math rather than cloning per-mode implementations.
- Camera input belongs in `Update`; camera presentation may be variable-rate.
- Culling/LOD decisions use actual camera projection/FOV and conservative patch
  bounds, never an assumed fixed aspect ratio.
- Keep debug visualization presentation-only and gated behind an explicit mode.
- Rocket terrain LOD debug centers must be converted with the same body
  orientation and flight `RenderOrigin` as terrain meshes. The view is shown
  only when both master debug and its F10 category toggle are enabled.

## Lighting and composition

- The Sun is a single `PointLight` at the origin whose intensity is derived from
  the solar constant; light direction is therefore radial and physically
  correct. Do not add a directional light for the Sun.
- Night sides are genuinely unlit for an airless body. `AmbientLight` is the
  presentation term that keeps them *legible* rather than crushed to black — it
  is a rendering choice, not modelled radiance, and must stay low enough that
  the terminator and phase geometry are still driven by the Sun. It is applied
  after the physically scaled irradiance, so it cannot invert day/night.
  Current value: `brightness: 0.22`, cool tint, in
  `src/application/solar_system_startup.rs`.
- Never fake a night-side fill with albedo-derived emissive: an earlier revision
  did that and it erased the terminator. Emissive is reserved for the Sun and
  bodies with a real emission texture (for example Earth's city lights).
- One camera per window. The UI renders in the scene camera's pass; a second
  overlay camera (`Camera2d` with `clear_color: None`) becomes the default UI
  target and composites with `LoadOp::Load`, which left closed panels visible on
  the target Android GPU. See the `android-ui-presentation` skill.
- Solar-map bodies with `AtmosphericOptics` render an exterior shell
  (`rendering/atmosphere.rs`, `assets/shaders/atmosphere_shell.wgsl`) that calls
  the same `sky_radiance_direction` as the dome. Its parameters are built in
  solar display units: the integral is homogeneous in `sigma * length`, so the
  atmosphere-to-radius ratio is preserved and f32 stays conditioned. The shell
  zeroes `ground_albedo` (the planet is drawn behind it) and zeroes the interior
  multiple-scatter fill (its altitude calibration does not transfer to an
  exterior observer). Do not spawn a second scattering implementation, and do
  not exaggerate the shell radius for visibility.

- The cloud deck, the terrain and the sea evaluate one shared lightning strike
  field (`cloud_lightning_emission` in `cloud_density.wgsl`) at the same
  body-fixed direction. A CPU-scheduled flash light is rejected: the weather map
  lives on the GPU, so the CPU cannot know which cell is convective, and a
  second decision would desync the ground from the deck. The Rust mirror in
  `rendering/lightning.rs` exists only for tests; the shader is the authority.
  Flashes are deterministic from the presentation clock, so captures reproduce.

## Validation

Test pure conversions and interpolation behaviour without opening a window. For
render changes, verify asset/entity lifetime, planet swaps, render-origin rebasing,
and terrain patch replacement/eviction. Verify all celestial visuals use the
same recorded ephemeris epoch. Run affected mode startups. Do not claim
visual correctness when the environment has no usable display; report logs and
the limitation instead.

Reject presentation state used as truth, second floating origin, planet-wide
high-resolution fallback geometry, synchronous terrain generation for visual
holes, and shader logic that silently replaces physical models.
