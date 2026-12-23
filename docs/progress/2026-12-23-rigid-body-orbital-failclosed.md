# 2026-12-23 — Rigid-body integration and orbital rate helpers fail closed

Scope: `RocketDynamicsState` integration/inertia helpers and shared
`physics_orbital::state_orbits` rate/transfer helpers.

## Defect

`RocketDynamicsState::integrate_translation`, `integrate_rotation`, and
`integrate_rigid_body` accepted non-finite/non-positive timesteps, non-finite
forces/torques, non-finite state, or non-positive mass and wrote `NaN` into the
authoritative state. Cylinder/rocket inertia helpers produced `NaN` for invalid
masses or dimensions. Shared orbital helpers (`vis_viva_speed_mps`,
`circular_speed_mps`, `circularize_burn_dv`, `hohmann_transfer_dv`,
`plane_change_dv`) propagated invalid radii, gravitational parameters, states,
or angles into `NaN`.

## Fix

- Translation, rotation, and coupled rigid-body integration validate state and
  input values before committing; invalid inputs leave state unchanged. The
  original small-displacement grouping in `integrate_rigid_body` is preserved
  so valid integration remains numerically identical.
- Cylinder/rocket/adjusted-mass inertia helpers return zero inertia and zero
  center of mass for non-finite or invalid masses/dimensions (finite negative
  ablation retains its existing clamp-to-zero behavior).
- Orbital speed/transfer helpers return zero on invalid inputs or negative
  radicands, preserve a finite radius in `circularize_burn_dv`, and keep valid
  finite results unchanged.

## Regression coverage

- `non_finite_dynamics_inputs_fail_closed`
- `orbital_rate_helpers_fail_closed_on_invalid_inputs`

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
rocket_dynamics tests                                  23 passed
physics_orbital tests                                  32 passed
full --lib suite                                       1562 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. All
three committed flight baselines passed unchanged. No device frame is claimed.

## Changed files

- `src/domain/services/rocket_dynamics.rs`
- `src/domain/services/physics_orbital/state_orbits.rs`
- `openspec/specs/rocket-dynamics/spec.md`
- `openspec/specs/precision-orbit-insertion/spec.md`
- `docs/scientific_correctness_audit.md`
- `docs/progress/2026-12-23-rigid-body-orbital-failclosed.md`
