# 2026-12-19 — Non-finite time acceleration falls back to real time

Scope: audit `SimulationTime::set_time_acceleration` and
`stepped_time_acceleration` in
`src/domain/services/simulation_time.rs`.

## Defect

`set_time_acceleration` used `factor.clamp(TIME_ACCELERATION_MIN,
ACCEL_10000X)`. For `NaN`, `f64::clamp` returns `NaN`, so the clock stored a
non-finite acceleration. `accrue_warp` then multiplied finite wall time by
`NaN` and added it to `pending_simulation_s`. The backlog became `NaN`,
`take_pending_fixed_steps` could never reserve a tick, and the authoritative
simulation clock stalled. `stepped_time_acceleration` likewise returned `NaN`
for a non-finite current value instead of the `1×` fallback already used by
`gated_time_acceleration`.

## Fix

- `SimulationTime::set_time_acceleration` stores `SimulationTime::REALTIME`
  when the request is non-finite, then clamps finite requests to
  `[TIME_ACCELERATION_MIN, ACCEL_10000X]`.
- `stepped_time_acceleration` returns real time for a non-finite current
  value before applying the decade clamp.
- Documented the fallback on `set_time_acceleration`.

Regression coverage:

- `non_finite_time_acceleration_falls_back_to_realtime` exercises `NaN`,
  `+∞`, and `−∞` through the setter and step helper, accrues 2 s of warp,
  asserts `pending_simulation_s` remains finite and exact, and confirms two
  fixed steps are reserved.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
simulation_time filter                                 21 passed
committed flight baselines                             included in full suite; all three unchanged
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
full --lib suite                                       1517 passed, 7 failed, 1 ignored
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. No
device frame is claimed.

## Changed files

- `src/domain/services/simulation_time.rs` — non-finite acceleration fallback
  and regression test.
- `openspec/specs/simulation-epoch/spec.md` — non-finite acceleration scenario.
- `docs/scientific_correctness_audit.md` — SC-39 record.
