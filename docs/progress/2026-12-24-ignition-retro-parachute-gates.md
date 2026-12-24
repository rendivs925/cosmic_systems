# 2026-12-24 — Ignition-budget planning, retro gimbal scaling, and main-canopy gate

Scope: available-thrust/delta-v ignition budgeting, retro-propulsion torque
scaling through gimbal allocation and control residuals, and main parachute
deployment gating.

## Defects

- `stage_available_thrust_body` skipped only `EngineState::Depleted`; an `Off`
  engine with no remaining ignition budget still contributed thrust and mass
  flow to guidance planning and staged delta-v although `command_lifecycle`
  cannot start it.
- Translational thrust was multiplied by `RetroPropulsionEffect`, but
  `propulsion_gimbal`, `control_system`'s gimbal-torque estimate, and gimbal
  allocation ignored the multiplier, overstating torque authority during
  supersonic retro/landing phases.
- `ParachuteDeploymentState::advance` required descent for the drogue but not
  the main canopy, so the main could deploy into an ascending airstream; a
  positive `main.deploy_mach` was also ignored.

## Fix

- Available-thrust planning admits `Running` engines and startable `Off`
  engines only (`ignition_count < max_ignitions`); a `Running` final-budget
  engine still contributes until shutdown.
- `RetroPropulsionEffect::effective_multiplier` provides a finite `[0, 1]`
  scale failing closed to zero when corrupt. Force, gimbal torque, allocation,
  and the control residual all share it.
- The main canopy gate now requires `vertical_speed_mps < 0` and enforces a
  positive `main.deploy_mach` (zero leaves the current runtime main config
  ungated by Mach).
- Regression tests cover available thrust/delta-v budget, retro-scaled gimbal
  torque, doubled allocation with near-zero residual, and main-canopy
  ascent/descent/Mach behavior.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
targeted SC-75 tests                                   5 passed
full --lib suite                                       1593 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. All
three committed flight baselines passed unchanged. No device frame is claimed.

## Changed files

- `src/domain/services/rocket_propulsion/engine.rs`
- `src/domain/services/rocket_propulsion/mod.rs`
- `src/domain/services/rocket_propulsion/delta_v.rs`
- `src/infrastructure/bevy_adapters/rocket/components/mod.rs`
- `src/infrastructure/bevy_adapters/rocket/propulsion.rs`
- `src/infrastructure/bevy_adapters/rocket/control.rs`
- `src/infrastructure/bevy_adapters/rocket/tests.rs`
- `src/domain/services/entry_physics.rs`
- `openspec/specs/rocket-propulsion/spec.md`
- `openspec/specs/rocket-guidance-control/spec.md`
- `openspec/specs/entry-physics/spec.md`
- `docs/scientific_correctness_audit.md`
- `docs/progress/2026-12-24-ignition-retro-parachute-gates.md`
