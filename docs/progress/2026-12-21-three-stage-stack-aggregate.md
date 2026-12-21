# 2026-12-21 — Three-stage separation keeps the surviving stack aggregate

Scope: serial staging in
`src/infrastructure/bevy_adapters/rocket/propulsion.rs`.

## Defect

`propulsion_staging` rebuilt the surviving vehicle from only the newly active
stage: geometry came from `stages[active_stage]`, and `upper_properties` used
`stage_mass_properties(active_stage, ...)`. This matched the shipped two-stage
vehicles because only one stage survives. In a three-stage stack, separating
stage 1 discarded stage 3's dry and propellant mass from the upper rigid body
and sized its inertia, COM, aerodynamic center of pressure, bottom contact
extent, and active-stage gimbal station to the middle stage alone. The next
consumption tick restored stage 3's mass from the shared inventory, causing a
post-separation mass/inertia/COM discontinuity while geometry and engine
origins stayed wrong.

## Fix

- Build the surviving serial envelope from every remaining stage:
  - height = sum of remaining stage heights,
  - radius = half the widest remaining stage diameter,
  - lower extent = minus half the summed height.
- Build `upper_properties` from `propulsion.mass_properties(*geometry,
  ablation_mass_loss_kg)`, the same aggregate authority used on the following
  fixed tick, with the composite height for separation spacing.
- Active-stage gimbal origin now uses the composite stack height, placing the
  lowest remaining stage at the bottom of the stack.

Two-stage behavior is unchanged because the remaining slice has one stage.

## Regression coverage

`three_stage_separation_keeps_the_remaining_stack_aggregate` runs the real
staging system on a three-stage stack with remaining propellant and payload.
It pins the composite height (`6.4 m`), widest radius (`0.6 m`), lower extent
(`-3.2 m`), mass (`1 200 kg`), inertia, COM, active-stage origin (`-1.2 m` in
the stack), and the spent first stage's own `950 kg` mass and `12.1 m`
geometry. Existing two-stage staging, 100× consumption, and booster recovery
separation tests pass unchanged.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
targeted staging tests                                 3 passed
full --lib suite                                       1535 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. All
three committed flight baselines passed unchanged. No device frame is claimed.

## Changed files

- `src/infrastructure/bevy_adapters/rocket/propulsion.rs` — composite remaining
  stack geometry and mass properties after serial separation.
- `src/infrastructure/bevy_adapters/rocket/tests.rs` — three-stage staging
  regression test.
- `openspec/specs/rocket-dynamics/spec.md` — surviving multi-stage stack
  scenario.
- `docs/scientific_correctness_audit.md` — SC-54 record.
- `docs/progress/2026-12-21-three-stage-stack-aggregate.md` — this record.
