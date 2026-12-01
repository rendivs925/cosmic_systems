## Context

Four of the five lanes are new presentation on top of existing authorities, and
one is a policy change. The design keeps the existing single-source rules: one
scattering model, one weather map, one terrain AO bake, one ephemeris Sun.

## 1. Exterior atmosphere shell

### Decision: reuse `sky_radiance.wgsl`, evaluate in display units

`sky_radiance_direction(params, position, dir, view_samples, sun_samples)` already
handles an observer outside the atmosphere: when `length(position) >= top_radius`
it starts the march at the entry intersection and ends at the ground or the top
of the atmosphere. That is exactly the exterior-view integral, so a second
implementation is rejected.

The model is homogeneous: scattering coefficients and lengths always appear as
`σ·ds`, so scaling every length by `s` and every coefficient by `1/s` leaves the
integral unchanged. Solar-map rendering already uses `PhysicalScale`
(`1 AU = 75 000` units, `planet_scale = 1.0`, so radii and distances share one
scale). Building `SkyParams` in **display units** therefore

- keeps planet radii at ~3 units instead of 6.4e6 m, so ray/sphere arithmetic is
  well conditioned in f32 at 1 AU (a metre-scale origin with a 1e11 magnitude
  loses ~12 significant digits in `b² − c`);
- preserves the true atmosphere-to-radius ratio (100 km shell on a 6 371 km
  body is 1.57 %), so the limb is scientifically proportional rather than an
  artistic halo;
- needs no shader branch: the shader is scale-free.

Conversion happens once per frame in the presentation layer:
`radius_units = radius_m * solar_display_units_per_meter`,
`sigma_per_unit = sigma_per_m * solar_meters_per_display_unit`.

### Decision: zero the surface bounce, keep the transmittance

`sky_radiance_direction` adds `transmittance * ground_radiance` when the ray hits
the planet and fills the whole in-scatter segment. For the rocket sky dome that
is the background. For an exterior shell the real planet mesh is already drawn
behind the shell, so the bounce would double the disc radiance. The shell sets
`ground_albedo = 0`, which removes only that term; the in-scatter and the
transmittance remain, so the blend `radiance + planet * transmittance` is the
physically correct composite.

The bounded multiple-scattering fill is also zeroed. Its strength is a function
of the **observer's altitude inside** the atmosphere; an exterior observer is
thousands of scale heights out, so the fraction saturates and would wash the
limb toward gray. The exterior limb is dominated by single scattering at the top
of the atmosphere, so the shell keeps the single-scattered chromaticity. A
proper exterior diffuse term would be a new model, not this fraction.

### Decision: near shell, premultiplied, no depth write

The shell is a UV sphere at `top_radius`. Back faces are culled so only the near
hemisphere rasterizes: every pixel of the shell silhouette then receives the
full camera-to-ground integral once. Faces are not double-drawn, so the
premultiplied blend is not applied twice. Depth test is on, depth write is off,
so the shell composites over the textured planet and over the starfield beyond
the limb.

`SkyMaterial` is not reused: it is camera-anchored, `NoFrustumCulling`, and
biased `1e6` behind everything as a background. The shell needs normal sorting
and frustum culling, so `AtmosphereShellMaterial` is a small material in
`rendering/atmosphere.rs` sharing `SkyParams` and adding nothing to the shader
interface.

### Per-body optics

`AtmosphericOptics::for_body` currently returns Earth only. It gains Venus, Mars,
Titan, Jupiter, Saturn, Uranus and Neptune. Each constructor documents its
source values (surface/1-bar radius, scale height, composition-derived Rayleigh
coefficients, haze/Mie terms, ozone or equivalent absorber). Bodies without a
modelled atmosphere keep returning `None`, so they render no shell — the same
"vacuum" rule the rocket sky already follows.

Rayleigh coefficients are derived rather than invented: the Earth value at
550 nm is the anchor, and a body's coefficient is scaled by the ratio of
`(refractivity)² · number density` to Earth's, using the body's published
surface pressure, temperature and composition. That is an explicit approximation
and is labelled as such; it is monotone in the real drivers (thicker or denser
atmosphere scatters more, and CO₂ scatters slightly more per molecule than N₂).

### Per-frame update

Solar-map bodies move every frame. One system reads the body's
`SolarMapPosition` (already authoritative for presentation), the shared Sun
direction, the illuminance at that distance, and the camera; it writes
`planet_center`, `sun_direction`, `sun_irradiance` into the shell material. Cost
is one small uniform upload per body and no allocation.

## 2. Mobile shadow parity

`android_presentation_defaults` currently forces `shadows_enabled = false` on
every directional light. Replace the blanket rule with:

- keep MSAA off (unchanged; it is the documented Android problem);
- keep shadows on, with a bounded mobile cascade configuration (two cascades,
  reduced far bound) so the cost is proportional to a phone;
- leave the desktop four-cascade configuration untouched;
- log the shadow configuration and the counted shadow casters in the existing
  `render: cameras=… msaa_off=… shadow_casters=…` diagnostic so the device
  proves which path it took;
- if the pipeline is rejected at runtime, log it once and continue without
  shadows rather than failing the frame.

The risk is a driver crash, which is why the change ships as its own APK and is
reverted if the log stops before the first `perf: alive` line.

## 3. Convective weather

The weather map already carries ranked coverage, type and convective vigour
plus a precipitation channel. Extend the shared density field with:

- **precipitation shaft**: below the deck base, density falls with a separate
  profile keyed to the precipitation channel, so a storm has a visible base to
  the ground rather than a flat-bottomed block;
- **convective base darkening**: the base extinction rises with convective
  vigour through the existing optical-depth path, not by a colour multiply;
- **lightning**: a deterministic function of (body-fixed cell, presentation
  clock) selects a small fraction of high-precipitation cells. A flash is a
  short, bounded emission added to the same radiance scale as the Sun. The
  **same shared function** is evaluated by the deck, the terrain and the sea at
  the same body-fixed direction, so the ground under a storm brightens from the
  strike that lights the deck above it. A CPU-scheduled point light was rejected
  because the weather map lives on the GPU and the CPU cannot know which cell is
  convective; evaluating one function at one cell is the only way the ground and
  the deck cannot disagree. The seed comes from the cell coordinate and the
  presentation clock, so a pinned capture is reproducible. No simulation state is
  touched.

## 4. Cloud temporal accumulation

**Status: the lighting half is implemented; the history half is blocked.**

The volumetric deck is shaded in the material's fragment stage. That stage cannot
read the previous frame's colour: there is no prepass, no motion-vector target and
no history texture, and a material cannot create a render-graph pass. A real
accumulation therefore needs a dedicated `ViewNode` that renders the deck to an
off-screen target, reprojects it by depth, rejects disocclusions and composites
it. That is a render-graph change whose failure mode is a blank or smeared deck,
and it cannot be validated in this environment. It is deliberately not attempted
blind; the requirement stays in the spec so the work is not lost.

What *is* implemented is the lighting half of the same lane, which needed no new
pipeline:

- The sun march now returns the first scattering order separately from the
  higher orders.
- The first order keeps the forward triple-lobe phase (the silver lining); the
  higher orders use a near-isotropic phase (`MULTI_SCATTER_ASYMMETRY = 0.15`).
- The octave weights are unchanged (`1 + 0.5 + 0.25` for three octaves), so the
  change redistributes light without adding energy.

Applying the single-scatter lobe to every octave put a silver lining on light
that had already scattered several times, which flattened the cloud body and
over-brightened its edges.

When the history pass is built, it should reuse Bevy's `ViewNode` and
`RenderGraph` infrastructure, keep the current material as the fallback when the
history is invalid, and expose a quality switch so a device that cannot afford it
still renders.

## 5. Ground micro-occlusion

The terrain AO bake owns large-scale occlusion and stays authoritative. The
contact term is a 4-tap rotated cross in `terrain_surface.wgsl`, read from the
depth prepass, multiplied only into the ambient/specular occlusion (never the
direct-sun correction), with a 0.65 m view-space bound so it stays at
decimetre scale. The taps are rotated per pixel so a flat surface cannot show a
regular grid.

Rocket mode adds `DepthPrepass` and `NormalPrepass` to the camera when it is
spawned; the solar and craft modes do not, so the map pays no prepass. The normal
pass is required, not optional: the terrain colour stage displaces vertices by
the LOD morph, the prepass can only apply the same morph when the vertex normal
is bound, and the prepass pipeline binds it only when the normal prepass is
present. Without the prepasses the whole term is `#ifdef`-compiled out and the
terrain is byte-identical to the previous render, which is the documented
degradation path.

The cost is a second geometry pass over the terrain on the device. That is the
one thing that needs measuring: the `perf: fps` line before and after the change.

## Risks

- Shadow enabling may crash a specific Android driver. Mitigation: separate
  build, log-first, revert path.
- Lightning frequency and brightness are aesthetic; they are bounded by an
  explicit energy budget and seeded, so they cannot affect determinism or
  physics.
- Temporal accumulation can ghost. Rejection is mandatory and tested by the
  existing deterministic capture path.
- Atmosphere shells add one transparent sphere per body; at solar-map scale that
  is a handful of extra draw calls, not a raymarch per pixel beyond the existing
  view-sampled integral.
