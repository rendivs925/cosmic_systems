# 2026-12-21 — Landing, entry, and attitude guidance fail closed

Scope: landing/entry/attitude/recovery-burn guidance in
`src/domain/services/guidance/{landing,entry,attitude,recovery_burn}.rs` and
their domain regression tests in `guidance/mod.rs`.

## Defect

The landing and entry guidance assumed finite, physically valid inputs.
`powered_descent_guidance_convex` called `f64::clamp(min_thrust_n,
max_thrust_n)`, which panics when minimum thrust exceeds maximum thrust or
either limit is `NaN`. Non-finite position, velocity, mass, gravity, bank
angle, or config limits propagated into `NaN` thrust, attitude, bank commands,
or surface range errors. `terminal_landing_guidance` could advance its
burn-sequence latch from invalid state. In `EntryBurnSequence::advance`, a
corrupt plan or non-finite altitude while already burning returned `Burn`
indefinitely instead of cutting off. Shared attitude helpers propagated
non-finite or zero directions and corrupt current attitudes into non-finite
target quaternions.

## Fix

- Landing guidance validates state, target, mass, thrust, tilt/time/gravity
  limits, and config before use. Invalid inputs return zero thrust with a
  finite neutral/vertical attitude, zero suicide-burn altitude, and no burn
  command; the terminal burn latch is not modified on invalid input.
- `default_surface_landing_target` returns zero on non-finite position/radius.
- Entry guidance validates state and corridor limits; invalid inputs return
  zero bank angle, zero range errors, or unchanged descent phase.
- `EntryBurnSequence::advance` validates state and plan; invalid input cannot
  start a burn and cuts off an already-started burn (`Complete`).
- Attitude helpers reject non-finite/zero directions and non-finite current
  quaternions, returning identity or the valid held attitude; an invalid bank
  angle becomes zero bank.
- Finite valid inputs retain their previous values.

## Regression coverage

- `landing_guidance_fails_closed_on_non_finite_or_invalid_inputs`
- `entry_guidance_fails_closed_on_non_finite_state_and_limits`
- `attitude_helpers_fail_closed_on_non_finite_or_zero_inputs`
- `invalid_entry_state_or_plan_never_ignites_and_cuts_off_a_started_burn`

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
guidance domain tests                                  52 passed
full --lib suite                                       1552 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. All
three committed flight baselines passed unchanged. No device frame is claimed.

## Changed files

- `src/domain/services/guidance/landing.rs` — landing guidance guards.
- `src/domain/services/guidance/entry.rs` — entry bank/range/phase guards.
- `src/domain/services/guidance/attitude.rs` — attitude helper guards and test.
- `src/domain/services/guidance/recovery_burn.rs` — entry-burn state/plan guards and test.
- `src/domain/services/guidance/mod.rs` — landing/entry regression tests.
- `openspec/specs/rocket-guidance-control/spec.md` — fail-closed guidance scenario.
- `docs/scientific_correctness_audit.md` — SC-60 record.
- `docs/progress/2026-12-21-guidance-failclosed.md` — this record.
