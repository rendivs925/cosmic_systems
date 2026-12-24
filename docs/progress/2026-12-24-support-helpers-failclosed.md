# 2026-12-24 — Landing gear, vehicle inventory, and engine-direction helpers fail closed

Scope: `LandingGear`/`ToppleFall`/`LegDeploymentState`, active-vehicle mass
and inertia helpers, staged ideal delta-v, and stage thrust direction guards.

## Defect

- Landing gear sizing clamped invalid design mass/stroke with `.max(1e-6)`.
  Because `f64::max` ignores `NaN`, corrupt inputs fabricated micro-mass/stroke
  springs or infinite stiffness. `touchdown_criteria` and `com_height_on_gear_m`
  propagated `NaN` geometry, `axial_force_n` returned `NaN`/infinite force, and
  `resolve_contact_step` stored `NaN` compression or injected `NaN` velocity on
  invalid penetration, timestep, mass, or direction. `LegDeploymentState::update`
  deployed on `-∞` altitude/speed or an infinite gate; an infinite mass rating
  accepted every load. `ToppleFall` stored/propagated non-finite tilt, gravity,
  CoM height, or timestep, and the contact topple monitor armed on a non-finite
  tilt.
- Active-vehicle mass/inertia helpers summed non-finite or negative stage dry
  mass, propellant, payload, or booster inventory into `NaN`/fabricated mass.
  `ActiveVehicleMassPropertiesInput::calculate` clamped invalid totals to a
  fabricated 1 kg, and `stage_mass_properties` silently clamped `NaN` inputs
  (or returned infinite mass with zero inertia).
- `StagedDeltaVInput::calculate` ignored `NaN`/negative payload or fuel and could
  return a nonzero budget from corrupt inventory.
- Stage thrust paths added mass flow for engines with a non-finite or zero
  thrust axis while contributing zero force (including the gimbaled path after
  its direction helper failed closed).

## Fix

- Landing gear validates sizing, geometry, contact, deployment, and mass-rating
  inputs. Invalid sizing returns zero springs; invalid contact returns a finite
  zero-force outcome; invalid geometry leaves criteria unwidened; deployment
  does not latch; non-finite fall state/inputs leave `ToppleFall` unchanged
  (non-finite initial tilt starts upright) while zero CoM height still completes.
  Contact topple arming/monitoring ignores non-finite tilt and resets the lean
  timer.
- Mass/inertia/stage-property helpers validate active-stage index, dry mass,
  propellant, payload, ablation, geometry, and booster inventory (including
  supplied booster count), returning zero properties on invalid inputs.
  `ActiveVehicleMassPropertiesInput` returns all-zero properties instead of a
  fabricated 1 kg vehicle; staged delta-v validates all attached inventory
  before computing and returns zero on invalid/non-finite results.
- Stage thrust paths skip engines whose thrust axis is non-finite or zero so
  they contribute neither thrust nor mass flow.

## Regression coverage

- `non_finite_landing_gear_inputs_fail_closed`
- `non_finite_tilt_does_not_arm_or_sustain_a_topple`
- `invalid_inventory_mass_and_delta_v_inputs_fail_closed`
- `stage_thrust_skips_invalid_engine_directions`

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
landing_gear domain tests                              16 passed
rocket_propulsion domain tests                         40 passed
topple adapter tests                                   2 passed
full --lib suite                                       1569 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. All
three committed flight baselines passed unchanged. No device frame is claimed.

## Changed files

- `src/domain/services/landing_gear.rs`
- `src/domain/services/rocket_propulsion/mass.rs`
- `src/domain/services/rocket_propulsion/delta_v.rs`
- `src/domain/services/rocket_propulsion/engine.rs`
- `src/domain/services/rocket_propulsion/gimbal.rs`
- `src/infrastructure/bevy_adapters/rocket/contact/topple.rs`
- `openspec/specs/staging-recovery/spec.md`
- `openspec/specs/rocket-propulsion/spec.md`
- `docs/scientific_correctness_audit.md`
- `docs/progress/2026-12-24-support-helpers-failclosed.md`
