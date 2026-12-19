# 2026-12-19 — Catch-tower verdict fails closed on non-finite state

Scope: audit `catch_verdict` in `src/domain/services/recovery.rs`.

## Defect

`catch_verdict` compared radial distance, relative speed, and attitude error
using only upper-bound `>` tests. A `NaN` in any stage input or tower limit
skipped all three rejection branches and returned `CatchVerdict::Captured`.
Negative infinity in attitude error also passed `abs() > max`. An undefined
approach state could be reported as a successful hardpoint capture.

## Fix

`catch_verdict` now validates criterion inputs in order:

- non-finite stage position, tower capture position, or capture radius ->
  `CaptureMiss::Position`;
- non-finite stage velocity or relative-velocity limit ->
  `CaptureMiss::Velocity`;
- non-finite attitude error or attitude-error limit ->
  `CaptureMiss::Attitude`;
- then the existing inclusive finite boundary comparisons apply.

Regression coverage: `catch_verdict_fails_closed_on_non_finite_state` injects
`NaN`, `+∞`, and `−∞` into each stage input and each tower field, and existing
boundary tests confirm finite inclusive behavior is unchanged.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
recovery filter                                        27 passed
committed flight baselines                             included in full suite; all three unchanged
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
full --lib suite                                       1520 passed, 7 failed, 1 ignored
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. No
device frame is claimed.

## Changed files

- `src/domain/services/recovery.rs` — fail-closed capture checks and regression
  test.
- `openspec/specs/staging-recovery/spec.md` — non-finite capture scenario.
- `docs/scientific_correctness_audit.md` — SC-42 record.
