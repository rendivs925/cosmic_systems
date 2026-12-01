# Cosmic Systems: agent and contributor instructions

This file is operational. It says what the codebase assumes, what not to break,
and how to verify a change. Details live in the referenced docs and skills, not
here.

## Repository map

| Path | Owns |
| --- | --- |
| `src/domain/` | Pure simulation: ephemerides, gravity, reference frames, atmosphere, terrain fields, vehicle dynamics, orbital mechanics. No Bevy. |
| `src/application/` | Startup, mode/plugin composition, configuration, headless scenarios. |
| `src/infrastructure/` | Bevy adapters: components, systems, assets, terrain streaming, rendering, input. |
| `src/presentation/` | UI, HUD, info panels. |
| `src/android/` | Android entry point, touch, startup diagnostics. |
| `assets/` | RON configs, textures, provisioned kernels. Large terrain payloads are not committed. |
| `openspec/specs/` | Requirements. `openspec/changes/` holds active changes. |
| `docs/` | Architecture, datasets, measurement, progress. Index: `docs/README.md`. |
| `.opencode/skills/` | Task playbooks. Load the matching skill before working in its area. |
| `scripts/` | Build, ingest, measurement and validation commands. |

## Before writing code

Audit first: what already exists, where it lives, who uses it, and whether it can
be extended. Prefer, in order: reuse, extend, fix, refactor, replace, invent.

Do not create a second implementation of gravity, frame conversion, planet
transforms, atmosphere, terrain height, camera math, or asset loading. Every
physical quantity has one authoritative source; find it and consume it.

## Architecture

- Domain logic is pure Rust with explicit SI units and no Bevy types. Bevy
  systems adapt domain models to ECS execution.
- ECS composition: small components for entity state, resources for genuinely
  global state, messages for events. No manager objects and no god resources.
- Features compose through plugins. A plugin represents a subsystem, not a file.
  Shared infrastructure stays shared; mode plugins add behavior, they do not fork
  the infrastructure.
- The three modes (`solar`, `craft`, `rocket`) must all keep starting. `cargo
  run` and `cargo run -- craft` must not regress when rocket work changes.
- Authoritative physics runs in `FixedUpdate`. Input, UI and camera run in
  `Update`; presentation synchronization in `PostUpdate`. Never derive physics
  from render frame time.
- Express system order with sets, `.chain()`, `.before()`/`.after()`. Do not rely
  on accidental ordering.

## Precision, frames and units

- Orbital and planet-scale state is `f64` in meters. Convert to a camera-relative
  render origin before any `f32` transform; never place an absolute
  SPICE-scale position in a `Transform`.
- Frames: SSB/ICRF → planet-centered inertial → body-fixed → local tangent →
  vehicle body. Use the existing conversion service and document any new frame.
- Names carry units when the type does not: `altitude_m`, `mass_kg`,
  `thrust_n`, `pressure_pa`. Constants have one home and a comment naming the
  source.

## Simulation versus presentation

Simulation is authoritative; rendering reads it. Transforms, meshes, materials,
shaders and camera pose are presentation. Terrain rendering consumes streamed
geometry and must not resample height, run erosion or choose collision data.
Atmosphere, ocean, clouds and lighting are independent presentation systems and
must not mutate terrain geometry or flight state.

Derived display values (for example the info panel's gravity and escape
velocity) are computed from the same catalog constants the simulation
integrates, not retyped.

## Determinism and tests

- Procedural generation is seeded. Simulation must not depend on wall-clock
  time, frame rate, entity spawn order, or unordered iteration where order
  matters.
- Deterministic captures pin pose and simulation time; use them for A/B frames.
- Pure domain calculations are testable without a window. Add unit tests for
  formulas, conversions and validation, and a regression test before changing a
  physics implementation.
- Physics, terrain and ephemeris constraints are documented in the matching
  skill and in `docs/scientific_correctness_audit.md`.

## Performance

Measure before optimizing. Use ECS parallelism first. No `unsafe`, custom
allocators, SIMD, lock-free structures or task pools without evidence of a real
bottleneck. Avoid per-frame allocation in simulation and presentation systems.

## Platform reality of this checkout

The development host is Android/Termux (`aarch64-linux-android`) with no usable
display and no adb.

- `cargo run` cannot open a window here. Verify with an APK and the startup log
  at `/sdcard/Android/media/com.rendivs925.cosmicsystems/cosmic_startup.log`.
- Build with `bash scripts/build_android_apk.sh` after sourcing
  `scripts/android_env.sh`. A bare `cargo check`/`clippy` invalidates the graph
  and makes the next Android build recompile Bevy (~25 min).
- State visual claims only when a device frame or log line supports them. If a
  check cannot run here, say which one and why.

## Validation

```bash
cargo fmt --check
cargo check --features dem
cargo clippy --features dem -- -D warnings
cargo test --features dem
cargo build --release --features dem
```

Run the three modes for startup or mode changes. Tests that read
`assets/large_files/terrain/` fail when the payload is absent; report that as a
missing dataset, not a pass.

## Change discipline

One purpose per commit. Be able to state why, what, where, what existing code it
reuses, what it replaces, and what can break. Do not expand scope with unrelated
refactors; record discovered debt instead.

Behavior changes need a requirement in `openspec/specs/` or an active change in
`openspec/changes/`. The `openspec` CLI is not installed here; specs and changes
are plain Markdown and are edited in place. A task is not verified because it
compiles: verified means tests pass, the runtime was inspected, and the evidence
is recorded in `docs/progress/`.

## Documentation rules

Write concrete facts about this codebase: file paths, commands, defaults,
limits and failure modes. Do not add generic engineering advice, marketing
adjectives, or restatements of obvious code. Prefer one authoritative
explanation and link to it. Update the matching skill when a workflow changes.
