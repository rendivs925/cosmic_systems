# 2026-12-24 — Reentry bank guidance sign and zero-reference corrections

Scope: `domain::services::guidance::entry` reentry bank-angle steering. The
downrange `EntryDescent` recovery profile does not use these corridor laws.

## Defects

- `reentry_bank_angle` documented and used the left-negative convention
  (positive crossrange means the target lies left, so bank is negative) in its
  constraint-violation branch, but its within-corridor branch multiplied a
  signed positive crossrange by a positive bank. A target to the right
  similarly received the wrong sign.
- `reentry_bank_angle_enhanced` formed corrections with
  `bank_magnitude * bank.signum()`. With a zero reference bank, `signum()` is
  zero, so violated and approaching constraints dropped the bank correction
  entirely instead of increasing bank magnitude.
- The enhanced law's final downrange magnitude adjustment could subtract below
  zero and let the subsequent crossrange multiplication invert the bank side.

## Fix

- `reentry_bank_angle` uses crossrange magnitude times the shared
  `crossrange_sign` in the within-corridor branch, matching the documented
  left-negative convention and the constraint branch.
- `reentry_bank_angle_enhanced` carries bank magnitude separately from sign,
  applies constraint-violation and approach increases to that magnitude, and
  clamps the combined downrange adjustment to `[0°, 90°]` before applying the
  crossrange sign.
- Added regression tests for positive/negative crossrange sign in both corridor
  states, zero-reference violation and approach corrections, negative reference
  magnitude, and the zero clamp.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
reentry_bank_angle targeted tests                      4 passed
guidance domain tests                                 59 passed
committed baseline tests                               3 passed unchanged
full --lib suite                                       1597 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload/Papua
fixtures. All three committed flight baselines passed unchanged. The downrange
recovery profile enters `EntryDescent` directly and does not call the reentry
corridor bank laws; the missing DEM payload means the committed deck landing
test still returns early here, so no runtime deck landing is claimed. No device
frame is claimed.

## Changed files

- `src/domain/services/guidance/entry.rs`
- `src/domain/services/guidance/mod.rs`
- `openspec/specs/rocket-guidance-control/spec.md`
- `docs/scientific_correctness_audit.md`
- `docs/progress/2026-12-24-reentry-bank-guidance.md`
