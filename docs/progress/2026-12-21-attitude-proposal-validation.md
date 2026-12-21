# 2026-12-21 — Arbitration rejects non-finite attitude proposals

Scope: command arbitration in
`src/infrastructure/bevy_adapters/rocket/control.rs`.

## Defect

`command_arbitration_system` sanitized throttle proposals with
`finite_throttle` but copied the winning target attitude directly from player,
assist, or autopilot input. A non-finite or zero-norm quaternion
therefore reached `RocketCommands::target_attitude` and then
`control_torque_body`, where attitude error and inertia-weighted torque became
non-finite and could propagate into gimbal/RCS commands and rigid-body
accumulators.

## Fix

- Added `finite_attitude`, accepting only finite quaternions with non-zero
  length squared.
- Direct, assisted, and autopilot branches now fall back to the last resolved
  valid target attitude when the owner's proposal is invalid.
- Valid attitudes pass through unchanged bit-for-bit.

## Regression coverage

`non_finite_or_degenerate_attitude_proposals_hold_the_last_resolved_target`
exercises direct player, assisted, and autopilot proposals containing `NaN`,
infinity, and a zero quaternion, asserting the last resolved attitude is held
in every case. The existing non-finite throttle test still passes.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
targeted attitude/throttle tests                       2 passed
full --lib suite                                       1536 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. All
three committed flight baselines passed unchanged. No device frame is claimed.

## Changed files

- `src/infrastructure/bevy_adapters/rocket/control.rs` — attitude validation
  and regression test.
- `openspec/specs/rocket-guidance-control/spec.md` — invalid attitude proposal
  scenario.
- `docs/scientific_correctness_audit.md` — SC-55 record.
- `docs/progress/2026-12-21-attitude-proposal-validation.md` — this record.
