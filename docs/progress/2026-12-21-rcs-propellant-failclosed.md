# 2026-12-21 — RCS allocation and propellant accounting fail closed

Scope: RCS allocation in `src/domain/services/rcs.rs`, propellant/thrust
accounting in `src/domain/services/rocket_propulsion/engine.rs`, and the ECS
allocation path in `src/infrastructure/bevy_adapters/rocket/control.rs`.

## Defect

`RcsCluster::allocate` treated a non-finite or negative `dt_s` as zero duration
via `dt_s.max(0.0)` while still assigning thruster duties. One call with an
invalid tick therefore reported commanded torque with zero propellant draw and
`saturated = false`. A corrupt cluster `isp_s` or thruster property could also
inject `NaN` into duty, torque, or propellant accounting. Separately,
`consume_propellant` accepted negative mass flow or duration and returned a
remaining inventory larger than the starting propellant (negative consumed
mass), while non-finite inputs produced `NaN` consumption and `burn_duration_s`
propagated `NaN` burn fraction.

## Fix

- `RcsCluster::allocate` validates duration (`finite > 0`), tank inventory
  (finite), torque command (finite), cluster `isp_s`/minimum impulse, and every
  thruster offset/axis/thrust before allocating. Invalid inputs return zero
  torque, zero duties, zero propellant, and `saturated = true`.
- `RcsCluster::representative` rejects non-finite or non-positive authority;
  `RcsThruster::torque_per_duty_nm` fails closed to zero on invalid geometry or
  negative/non-finite thrust.
- `thrust_from_isp` and `mass_flow_from_thrust` reject non-finite/negative
  inputs (and zero/non-positive `Isp` for mass flow).
- `consume_propellant` rejects non-finite/non-positive inventory (returning
  zero remaining/consumed) and invalid/non-positive flow or duration (holding
  the existing inventory with zero consumed mass), so negative flow can no
  longer create propellant.
- `burn_duration_s` rejects non-finite or non-positive inputs and returns zero.
- Finite valid inputs retain their previous values.

## Regression coverage

- Domain:
  `non_finite_or_invalid_rcs_inputs_fail_closed`,
  `non_finite_or_negative_consumption_inputs_fail_closed`.
- ECS adapter:
  `corrupt_rcs_cluster_fails_closed_without_propellant_draw`, asserting a
  corrupt-`Isp` cluster adds no torque, draws no propellant, reports a saturated
  allocation, and leaves the final-stage tank unchanged.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
targeted SC-59 + RCS domain tests                      9 passed
full --lib suite                                       1548 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. All
three committed flight baselines passed unchanged. No device frame is claimed.

## Changed files

- `src/domain/services/rcs.rs` — allocation/thruster guards and domain test.
- `src/domain/services/rocket_propulsion/engine.rs` — thrust/mass-flow/
  consumption/burn-duration guards.
- `src/domain/services/rocket_propulsion/mod.rs` — propellant accounting test.
- `src/infrastructure/bevy_adapters/rocket/control.rs` — ECS regression test.
- `openspec/specs/rocket-guidance-control/spec.md` — RCS/propellant fail-closed
  scenario.
- `docs/scientific_correctness_audit.md` — SC-59 record.
- `docs/progress/2026-12-21-rcs-propellant-failclosed.md` — this record.
