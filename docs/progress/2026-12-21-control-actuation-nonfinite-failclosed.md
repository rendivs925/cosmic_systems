# 2026-12-21 — Control and actuation fail closed on non-finite inputs

Scope: control-domain torque/PID helpers in `src/domain/services/control.rs`,
actuation limits in `src/domain/services/actuation.rs`, gimbal helpers in
`src/domain/services/rocket_propulsion/gimbal.rs`, engine operating-point and
thrust helpers in `src/domain/services/rocket_propulsion/engine.rs`, and the
rocket control/actuation ECS adapters in
`src/infrastructure/bevy_adapters/rocket/control.rs`.

## Defect

Actuation limits called `f32/f64::clamp` directly with command and limit
values. A `NaN` range or negative authority limit panicked inside `clamp`,
while non-finite commands propagated `NaN` through throttle, gimbal, and RCS
outputs. In the domain controller, a non-finite target/current attitude,
angular rate, inertia, gain, or timestep produced `NaN` torque and poisoned the
PID integral, which then flowed into the gimbal and RCS commands. Engine
operating-point, ISP, and stage thrust helpers likewise propagated non-finite
throttle or ambient pressure into `NaN` thrust and mass flow.

## Fix

- `limit_throttle_slew`: non-finite current/desired throttle cuts off to zero;
  non-finite, negative, or zero-duration slew limits hold the last finite
  throttle without panicking.
- `clamp_deflection`, `clamp_gimbal`: non-finite commands/ranges or negative
  gimbal ranges fail closed to neutral zero.
- `clamp_rcs_torque`: non-finite or negative authority limit returns zero
  torque; non-finite command components are zeroed per axis.
- `attitude_error_body`/`attitude_error_angle`, `integral_with_anti_windup`,
  `clamp_torque`, and `control_torque_body`: non-finite inputs return zero
  torque and preserve a finite integral; a corrupt integral is reset before
  the solve. `integral_with_anti_windup` also rejects negative `dt`/clamp.
- `gimbaled_thrust_direction_body`, `gimbal_torque_body`, staged gimbal
  thrust/torque, and gimbal allocation reject non-finite geometry, torque,
  throttle, pressure, or angles with zero/neutral outputs.
- `selected_isp`, `EngineOperatingPoint::from_engine`,
  `clamp_throttle_range`, and staged thrust helpers reject non-finite or
  non-positive engine parameters with zero thrust/mass flow.
- Finite inputs retain their previous values bit-for-bit.

## Regression coverage

- Domain:
  `non_finite_or_invalid_actuation_inputs_fail_closed`,
  `non_finite_control_inputs_fail_closed_and_preserve_integral`,
  `non_finite_propulsion_inputs_fail_closed`,
  `non_finite_gimbal_inputs_fail_closed`.
- ECS adapters:
  `non_finite_flight_state_yields_zero_control_commands`,
  `non_finite_actuation_commands_fail_closed`.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
targeted SC-57 tests                                   6 passed
full --lib suite                                       1544 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. All
three committed flight baselines passed unchanged. No device frame is claimed.

## Changed files

- `src/domain/services/actuation.rs` — actuation guards and domain test.
- `src/domain/services/control.rs` — PID/attitude/torque guards and test.
- `src/domain/services/rocket_propulsion/engine.rs` — engine/ISP/throttle
  guards.
- `src/domain/services/rocket_propulsion/gimbal.rs` — gimbal guards and test.
- `src/domain/services/rocket_propulsion/mod.rs` — propulsion test.
- `src/infrastructure/bevy_adapters/rocket/control.rs` — adapter tests.
- `openspec/specs/rocket-guidance-control/spec.md` — fail-closed scenarios.
- `docs/scientific_correctness_audit.md` — SC-57 record.
- `docs/progress/2026-12-21-control-actuation-nonfinite-failclosed.md` — this
  record.
