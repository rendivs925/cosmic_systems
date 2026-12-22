# 2026-12-22 — Ascent pitch and transfer guidance fail closed

Scope: ascent pitch scheduling/direction helpers and orbital transfer/deorbit
guidance in `src/domain/services/guidance/{ascent,transfer}.rs`, plus the ECS
transfer branch in `src/infrastructure/bevy_adapters/rocket/guidance.rs`.

## Defect

The gravity-turn pitch schedules divided by the profile span without validating
altitude/time input or profile fields: a `NaN` input propagated into a `NaN`
pitch angle, and a zero span produced `0/0`. Ascent direction helpers and
`advance_ascent_phase` accepted non-finite state. Transfer solvers
(`deorbit_burn_dv`, `hohmann_transfer`, `bielliptic_transfer`,
`combined_maneuver_dv`) produced `NaN`/infinite delta-v or times on corrupt
radii, gravitational parameters, or angles. `transfer_burn_phase` classified
non-finite orbital state as `Departure`, and the ECS transfer branch would then
command full-throttle departure thrust toward an invalid target.

## Fix

- Ascent pitch schedules, gate checks, direction helpers, and phase advancement
  require finite inputs and valid profile spans; invalid schedules stay
  vertical and invalid directions become a finite unit fallback.
- Transfer solvers return zero solutions for non-finite/non-positive
  parameters; a bi-elliptic intermediate apoapsis must lie outside both circular
  orbits.
- Invalid transfer state classifies as `Coast` rather than `Departure`.
- Deorbit targeting fails closed to zero delta-v with identity attitude.
- The adapter transfer branch holds zero throttle and a finite prograde attitude
  when target, state, orbital elements, or velocity are invalid.
- Finite valid inputs retain their previous values.

## Regression coverage

- Domain:
  `ascent_guidance_fails_closed_on_non_finite_or_invalid_inputs`,
  `transfer_guidance_fails_closed_on_non_finite_or_invalid_inputs`.
- ECS adapter:
  `transfer_guidance_cuts_off_on_non_finite_state_or_target`, including a
  finite-target departure-burn sanity case.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
guidance domain tests                                  54 passed
targeted SC-61 tests + adapter test                    3 passed
full --lib suite                                       1555 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. All
three committed flight baselines passed unchanged. No device frame is claimed.

## Changed files

- `src/domain/services/guidance/ascent.rs` — ascent pitch/gate/direction guards.
- `src/domain/services/guidance/transfer.rs` — transfer/deorbit solver guards.
- `src/domain/services/guidance/mod.rs` — ascent/transfer regression tests.
- `src/infrastructure/bevy_adapters/rocket/guidance.rs` — transfer branch guard and adapter test.
- `openspec/specs/rocket-guidance-control/spec.md` — expanded fail-closed guidance scenario.
- `docs/scientific_correctness_audit.md` — SC-61 record.
- `docs/progress/2026-12-22-ascent-transfer-failclosed.md` — this record.
