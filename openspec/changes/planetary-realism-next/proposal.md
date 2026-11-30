## Why

The planetary-realism programme's own 45-task roadmap is closed, but five gaps
remain between "physically modelled" and "looks like a real place". They were
found by auditing the shipped code, not by re-reading the roadmap:

1. **Solar-map bodies have no atmosphere.** Solar mode spawns a textured sphere,
   a cloud shell and Saturn's rings. `sky_radiance.wgsl` already contains a
   physically based single-scattering model with Rayleigh, Mie and ozone terms,
   but it is only applied to the rocket-mode sky dome. Earth therefore has no
   blue limb and Venus no haze when viewed from the system view — the screen the
   application opens into.
2. **Shadows are hard-disabled on Android.** `android_presentation_defaults`
   sets `shadows_enabled = false` on every `DirectionalLight` and `Msaa::Off` on
   every camera, citing two 2019 Bevy issues. The rocket sun's four-cascade
   configuration in `rocket/environment.rs` is therefore never exercised on the
   device, while desktop renders it. This is a blanket disable, not a capability
   check.
3. **No lightning, precipitation or storm cells.** The cloud weather map already
   carries a precipitation channel, but nothing reads it: convective vigour only
   shapes density. There is no rain, no darker convective base, and no flash.
4. **The cloud pass has no temporal accumulation.** It jitters with
   interleaved-gradient noise and compensates by marching every frame. The
   documented specification calls for temporal reprojection and
   quarter-resolution marching; neither exists, so the deck is limited by the
   step count that can be afforded per frame.
5. **No screen-space occlusion.** There is no SSAO, contact shadow, TAA or SSR
   anywhere in `src/`. Ground detail depends entirely on the baked terrain AO,
   so close ground shots read as a textured mesh rather than real terrain.

## What Changes

- **Exterior atmosphere shells.** Every solar-map body with modelled atmospheric
  optics gets a shell mesh shaded by the same `sky_radiance.wgsl` integral used
  by the rocket sky. The model is evaluated in solar display units, which makes
  the integral scale-invariant and keeps f32 ray/sphere arithmetic conditioned
  at 1 AU. The shell's surface bounce term is zeroed because the real planet is
  drawn behind it.
- **Per-body atmospheric optics.** `AtmosphericOptics::for_body` gains Venus,
  Mars, Titan and the four gas giants with published composition, scale height,
  surface radius and opacity values, each cited in its constructor.
- **Mobile shadow parity.** The blanket Android disable is replaced by a
  bounded mobile cascade configuration and an explicit capability decision. If
  the driver rejects the shadow pipeline the renderer falls back and logs it; it
  does not silently lose shadows on every platform.
- **Convective weather.** Weather-map precipitation and convective vigour drive
  storm cells: a darker, taller convective base, a precipitation shaft below the
  deck, and deterministic lightning flashes that illuminate the deck, the cloud
  shadow and the terrain through the same light path as the Sun.
- **Cloud temporal accumulation.** A history buffer with depth-and-normal
  rejection accumulates the stochastic march, and the deck marches at reduced
  resolution when the accumulated history is valid. Ghosting is bounded and
  rejected at disocclusions.
- **Ground micro-occlusion.** A screen-space contact term resolves occlusion
  below the baked terrain AO resolution, gated so the bake remains the
  authoritative large-scale term.

## Capabilities

### New Capabilities

None. Every change amends a capability that already owns the requirement.

### Modified Capabilities

- `atmosphere`: adds the exterior-view scattering shell requirement for
  solar-map bodies and the per-body optics that feed it.
- `scientific-lighting`: adds platform shadow availability and the rule that the
  atmosphere shell is lit by the same shared optics as the sky.
- `cloud-deck`: adds convective precipitation, lightning and temporal
  accumulation.
- `terrain-lighting-occlusion`: adds screen-space contact occlusion below the
  bake's resolution.

## Impact

- `assets/shaders/sky_radiance.wgsl` is reused unchanged; a new thin
  `atmosphere_shell.wgsl` evaluates it for an exterior observer.
- New `rendering/atmosphere.rs` (material, component, plugin, per-frame uniform
  update) and shell spawning in `application/solar_system_startup.rs`.
- `domain/value_objects/atmospheric_optics.rs`: additional body constructors
  with cited constants and unit tests.
- `application/app_builder.rs`: Android shadow policy.
- `assets/shaders/clouds.wgsl`, `cloud_density.wgsl`: precipitation shaft,
  lightning emission; `rendering/materials.rs`: new uniform fields.
- `assets/shaders/terrain_surface.wgsl`: contact occlusion term.
- No simulation, collision, terrain-height, ephemeris or physics change. Every
  addition is presentation and is gated behind existing quality controls.
- Visual verification is device- and desktop-side; this environment has no
  usable display, so frames are produced by the existing offscreen capture path
  or by the user on the phone.
