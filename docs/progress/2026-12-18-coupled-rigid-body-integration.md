# 2026-12-18 — Coupled COM/geometric-origin rigid-body integration

Scope: fix the translational-coupling residual recorded in
`docs/progress/2026-12-18-contact-impulse-com-offset.md`. The rocket state is
carried at the assembly geometric origin, while external forces accelerate the
center of mass. The old fixed step advanced the origin velocity by `F/m` and
rotated the body about the origin, so an off-center `center_of_mass_m` violated
Newton–Euler translation/rotation coupling. The authoritative fixed step now
integrates at the COM and converts back to the geometric origin.

## Corrected equations

For body-frame COM offset `c = center_of_mass_m`, orientation `R`, body angular
velocity `ω`, torque `τ_C` about the COM and total force `F`:

```text
r_C = r_O + R·c
v_C = v_O + (R·ω) × (R·c)
α_body = I⁻¹(τ_C − ω × (I·ω))
ω_new = ω + α_body·dt
R_new = normalize(R · quat(ω_new·dt))
v_C_new = v_C + F/m·dt
r_C_new = r_C + v_C_new·dt
r_O_new = r_C_new − R_new·c
v_O_new = v_C_new − (R_new·ω_new) × (R_new·c)
```

This gives the coupling
`a_O = F/m − α_world × (R·c) − ω_world × (ω_world × (R·c))`. When
`center_of_mass_m = 0` the step is bit-for-bit the old separate
translation/rotation update.

## Implementation

- `RocketDynamicsState::integrate_rigid_body` in
  `src/domain/services/rocket_dynamics.rs` performs the coupled semi-implicit
  Euler step. The origin position is updated incrementally by
  `v_C_new·dt + (R_old·c − R_new·c)` to avoid subtracting planet-scale absolute
  positions (`p_O = r_C − R·c`) and adding f64 cancellation.
- `src/infrastructure/bevy_adapters/rocket/dynamics.rs::integrate_6dof` calls
  the coupled step for the authoritative fixed tick. `PreContactVelocity` is
  recorded from the post-integration, pre-contact velocity as before.
- `integrate_translation` and `integrate_rotation` remain documented component
  helpers; the docs state that callers applying both must use
  `integrate_rigid_body`.

## Tests added

- `rigid_body_step_matches_separate_steps_when_com_is_zero` — exact equality of
  position, velocity, orientation, angular velocity and angular acceleration
  with the separate component helpers at zero COM offset.
- `zero_force_spin_keeps_the_off_center_com_inertial` — 1,000 torque-free
  half-radian spin steps with a 3-axis COM offset; COM position follows its
  inertial line within `1e-8 m` over 1 s (measured `1.9e-9 m`) and COM velocity
  stays constant within `1e-9 m/s`, while the geometric origin moves >0.1 m
  around the COM.
- `zero_force_torque_rotates_the_origin_about_a_fixed_com` — zero force plus a
  body-Z torque keeps the COM on its inertial line within `1e-12 m` while the
  origin moves >1e-3 m due to rotation about the off-center COM.
- Existing `contact_impulse_*`, `world_angular_momentum_conserved_torque_free_tumbling`,
  and one-day coast conservation tests still pass.

## Baseline re-recording

The changed equation affects any fixed trajectory with non-zero COM offset and
attitude motion. Re-recorded through the explicit `REGRESSION_RECORD=1`
workflow, with reviewed audit metadata in each fixture and a new section in
`tests/baselines/README.md`:

- `tests/baselines/ascent-gravity-turn.ron` — first exceeds the 1e-6 m/s
  velocity tolerance at tick 855 (13.36 s) and the 1e-3 m position tolerance at
  tick 973 (15.20 s); divergence at tick 1280 (20 s) is 0.0755 m and
  0.0377 m/s.
- `tests/baselines/leo-insertion-safe.ron` — tick-2 state shifts by 5.22e-5 m
  and 3.34e-3 m/s; it still reaches `Orbit` with thrust cut at the circular
  200 km target.
- `tests/baselines/ascent.ron` is unchanged (first 4 s remains within tolerance).
- All three deterministic fixtures still pass bitwise reproducibility and
  signed hash-chain validation. No guidance, propulsion, control, fixed step,
  or tolerance was changed.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
cargo_android.sh check --tests --features dem          clean
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
rocket_dynamics::tests filter                          21 passed
determinism_regression_tests filter                    8 passed
full --lib suite                                       1502 passed, 7 failed, 1 ignored
scripts/validate_ephemeris.sh                          15 passed, 0 failed, 0 unverified
```

The 7 failures are still exactly the known missing terrain-payload tests.

## Changed files

- `src/domain/services/rocket_dynamics.rs` — coupled integrator, tests, docs.
- `src/infrastructure/bevy_adapters/rocket/dynamics.rs` — use coupled step.
- `tests/baselines/ascent-gravity-turn.ron`, `tests/baselines/leo-insertion-safe.ron` — reviewed re-recording.
- `tests/baselines/README.md`, `.opencode/skills/reference-frames-and-precision/SKILL.md` — workflow and convention docs.
