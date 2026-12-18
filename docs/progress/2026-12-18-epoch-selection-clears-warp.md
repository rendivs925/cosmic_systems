# 2026-12-18 — Selecting a UTC start epoch clears queued warp

Scope: audit `SimulationTime` epoch selection against the bounded fixed-step
runner.

## Defect

`SimulationTime::set_scientific_epoch_from_utc` set `sim_time_s = 0.0` for the
new physical start instant but left `pending_simulation_s` untouched. Any warp
already queued against the previous epoch remained in the backlog and was
executed on the next render pass, advancing the new epoch before a single tick
had been accrued for it.

## Fix

The method now clears `pending_simulation_s` together with `sim_time_s`.
Queued warp is wall time accrued against the previous epoch; the new epoch
advances only through fixed ticks accrued after the selection.

Regression test
`selected_utc_start_discards_unexecuted_warp_backlog` accrues a 5 s backlog,
selects a valid UTC start, and asserts `sim_time_s == 0`,
`pending_simulation_s == 0`, and `take_pending_fixed_steps() == 0`.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
simulation_time filter                                 all passed
determinism_regression_tests                           8 passed; all three baselines unchanged
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
full --lib suite                                       1510 passed, 7 failed, 1 ignored
```

The 7 full-suite failures are the unchanged missing terrain-payload tests.

## Changed files

- `src/domain/services/simulation_time.rs` — clear queued backlog and test.
- `openspec/specs/simulation-epoch/spec.md` — start-epoch selection scenario.
- `docs/scientific_correctness_audit.md` — SC-32 record.
