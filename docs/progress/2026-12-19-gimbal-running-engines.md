# 2026-12-19 — Gimbal allocator respects engine state

Scope: audit `src/domain/services/rocket_propulsion/gimbal.rs` against the
thrust/torque consumers and engine lifecycle semantics.

## Defect

`allocate_gimbal_deflections_at_stage_origin` built its torque map using
`engine_thrust_n` for every engine in the supplied slice, ignoring
`EngineState`. `stage_gimbal_torque_body`, `stage_gimbaled_thrust_body`, and
`stage_thrust_body` all include only `EngineState::Running` engines.

If a selected engine set contained an off or depleted engine, the allocator
included its phantom thrust in the inverted torque map, scaling the commanded
deflection down and mis-trimming any static torque. With no running engine it
could still compute nonzero deflections even though the physical gimbal torque
is identically zero.

## Fix

- `allocate_gimbal_deflections_at_stage_origin` filters the supplied engine
  slice to `EngineState::Running` before computing the zero-deflection,
  test-deflection, and affine-map torques. Empty or all-non-running sets
  therefore allocate `(0.0, 0.0)`.
- Documented the running-only contract on the allocator.

Regression coverage:

- `gimbal_allocation_uses_only_running_engines` verifies that an off engine at
  the same station does not dilute the inversion, that the torque produced by
  `stage_gimbal_torque_body` reproduces the command, and that a slice of only
  depleted/off engines returns zero deflections.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
gimbal filter                                          11 passed
committed baseline filter                              3 passed; all three baselines unchanged
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
full --lib suite                                       1512 passed, 7 failed, 1 ignored
```

The 7 full-suite failures are the unchanged missing terrain-payload tests.
No device frame is claimed.

## Changed files

- `src/domain/services/rocket_propulsion/gimbal.rs` — running-only allocation
  and regression test.
- `openspec/specs/rocket-propulsion/spec.md` — allocation engine-state scenario.
- `docs/scientific_correctness_audit.md` — SC-35 record.
