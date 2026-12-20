# 2026-12-20 — Exhausted boostback no longer commands full throttle

Scope: audit `domain::services::guidance::boostback` and the boostback adapter
branch in `src/infrastructure/bevy_adapters/rocket/guidance.rs`.

## Defect

`boostback_guidance` computed available acceleration as `max_thrust_n / mass`
and then clamped `accel_mag / available_accel` to `[0.05, 1.0]`. When the
active stage had no burnable propellant (or an invalid mass/thrust), the
available thrust was zero and the ratio became infinite, which clamped to
`1.0`. The exhausted-stage handoff therefore wrote a full-throttle command for
one fixed tick before switching to `EntryDescent`, even though no engine could
produce thrust. Non-finite state or thrust inputs could also propagate a NaN
attitude/throttle command downstream.

## Fix

- Reject non-finite position, velocity, launch site, mass, or non-positive mass
  and return identity attitude, zero throttle, `complete = false`.
- Treat zero-radius position, non-finite horizontal error/velocity, zero or
  non-positive/non-finite maximum thrust, and non-finite available acceleration
  as coast with zero throttle and a finite attitude.
- Finite boostback inputs retain the existing PD law and bounded throttle.

## Regression coverage

- Domain `boostback_fails_closed_without_valid_thrust_or_state` covers zero,
  negative, NaN, and infinite mass/thrust, invalid state vectors, zero
  position, and a valid finite nonzero-thrust case.
- Adapter `exhausted_boostback_first_tick_commands_zero_throttle` runs the real
  guidance system with zero propellant on the first Boostback tick and asserts
  `RocketCommands::throttle_cmd == 0.0` and the transition to `EntryDescent`
  (the old path wrote `1.0`).
- Existing `exhausted_boostback_hands_off_to_engines_first_entry_descent` and
  the other boostback domain tests still pass.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
targeted boostback tests                               6 passed
full --lib suite                                       1533 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. All
three committed flight baselines passed unchanged. No device frame is claimed.

## Changed files

- `src/domain/services/guidance/boostback.rs` — fail-closed guards and domain
  regression test.
- `src/infrastructure/bevy_adapters/rocket/guidance.rs` — handoff-tick zero
  throttle regression test.
- `openspec/specs/staging-recovery/spec.md` — unavailable-authority scenario.
- `docs/scientific_correctness_audit.md` — SC-52 record.
- `docs/progress/2026-12-20-boostback-zero-thrust-command.md` — this record.
