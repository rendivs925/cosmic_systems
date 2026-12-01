## 1. Solar-map atmosphere shells

- [x] 1.1 Add per-body `AtmosphericOptics` constructors for Venus, Mars, Titan, Jupiter, Saturn, Uranus and Neptune, with cited composition, surface radius, scale height and opacity values, and unit tests asserting each differs from Earth and from the others.
- [x] 1.2 Extend the existing `AtmosphericOptics::for_body` match so the solar-map shell and the rocket sky read one source, and keep the test that an airless body returns `None`.
- [x] 1.3 Add `rendering/atmosphere.rs`: `AtmosphereShellMaterial` over `SkyParams`, an `AtmosphereShell` component, a `MaterialPlugin`, and the per-frame uniform update that builds the parameters in solar display units.
- [x] 1.4 Add `assets/shaders/atmosphere_shell.wgsl` evaluating the shared `sky_radiance_direction` from the camera with the surface bounce zeroed, premultiplied output, and back-face culling.
- [x] 1.5 Spawn one shell per body with optics in `spawn_celestial_body`, sized at the true top radius ratio, and register the material/plugin in the solar and craft modes only.
- [x] 1.6 Add tests: display-unit conversion is scale-invariant, shell radius ratio equals the optics ratio, and the surface-bounce term is zero for a shell.

## 2. Mobile shadow parity

- [x] 2.1 Replace the blanket Android `shadows_enabled = false` with a bounded mobile cascade configuration and keep the desktop four-cascade path unchanged.
- [x] 2.2 Report the active cascade count and shadow-caster count in the Android startup diagnostics, and log a rejected shadow pipeline once without failing the frame.
- [ ] 2.3 Verify on device: the log reports a non-zero shadow-caster count and the process survives the first 30 s; revert if it does not.

## 3. Convective weather and lightning

- [x] 3.1 Add the precipitation shaft profile and convective-base extinction to the shared density field, keyed to the weather map's precipitation and convection channels.
- [x] 3.2 Add deterministic, seeded lightning cells and a bounded flash emission evaluated from one shared function by the deck, the terrain and the sea.
- [x] 3.3 Add the Rust mirror of the strike field and tests for determinism, the clear-air gate, the energy bound, and that the mirror constants match the shader.
- [ ] 3.4 Capture a storm frame at a fixed pose and time and record it in the visual-evidence registry.

## 4. Cloud temporal accumulation and lighting

- [x] 4.1 Return the first scattering order separately from the higher orders and give the higher orders a near-isotropic phase, preserving the octave energy series exactly.
- [x] 4.2 Add tests for the phase separation, the preserved octave energy, and for the shader keeping the split.
- [ ] 4.3 Build the history pass: a render node, depth reprojection, and depth/normal rejection. Blocked: a material fragment stage cannot read the previous frame, and the failure mode of a blind render-graph change is a blank deck.
- [ ] 4.4 Add reduced-resolution marching gated on history validity. Blocked with 4.3.
- [ ] 4.5 Capture a static and a moving frame pair to evidence the accumulation.

## 5. Ground micro-occlusion

- [x] 5.1 Add the screen-space contact term to `terrain_surface.wgsl`: a per-pixel rotated 4-tap cross from the depth prepass, bounded to 0.65 m and multiplied only into the ambient/specular occlusion.
- [x] 5.2 Gate the term on `DepthPrepass` + `NormalPrepass` (the morph needs the normal) that rocket mode adds to its camera, so the term compiles out and the terrain is unchanged without them.
- [ ] 5.3 Verify on device: a close-ground frame shows contact darkening and the `perf: fps` line shows the two prepasses are affordable; revert if they are not.

## 6. Repository checks

- [x] 6.1 Run `cargo fmt --check`, `cargo clippy --all-targets --features dem`, and `cargo check --no-default-features`; all pass. `cargo test` compiles, but the library suite fails on this host because `assets/large_files/terrain/earth_etopo2022_30s_ice_surface_cs2048_v3.csdem` is absent (20 terrain-dependent tests; no failure names a changed file).
- [ ] 6.2 Build the Android APK, install it, and record the log lines that prove each enabled lane. Built through 0.3.22; device logs pending.
- [ ] 6.3 Update `docs/progress/DASHBOARD.md` and `README.md` with the active-change state and the static gate; `VISUAL_EVIDENCE.md` rows still need the three device frames.
