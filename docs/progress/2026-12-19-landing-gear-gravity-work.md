# 2026-12-19 — Landing-gear energy capacity includes gravity work

Scope: audit `src/domain/services/landing_gear.rs` against its stated dynamic
sizing and touchdown acceptance contract.

## Defect

`LandingGear::new` sized spring stiffness as
`max(m·g/(f·x), m·v²/x²)`, and `absorbs_touchdown_energy` compared the
touchdown kinetic energy `½·m·v²` only with the full-stroke spring work
`½·k·x²`.

Compressing the strut from full extension to full stroke lowers the vehicle by
`x`, releasing gravitational potential `m·g·x` that the spring must also store
if damping is to remain excluded margin. With the half-stroke static
stiffness `k_static = m·g/(0.5·x) = 2·m·g/x`, full-stroke spring work equals
`m·g·x` exactly. The old acceptance check therefore reported capacity while
spring work alone left no room for kinetic energy at full stroke.

## Fix

- `LandingGear::new` now requires
  `½·k·x² ≥ ½·m·v_design² + m·g·x`, i.e.
  `k_dynamic = m·v²/x² + 2·m·g/x`, and takes
  `max(k_static, k_dynamic)`.
- `absorbs_touchdown_energy` compares
  `½·m·v² + m·g·x ≤ ½·k·x²` (with a `1e-12` relative numerical tolerance)
  and rejects non-finite or non-positive mass/stroke and non-finite speed
  inputs.
- Damping remains additional margin and is not counted in capacity.

Regression coverage:

- `spring_sizing_meets_static_and_dynamic_requirements` pins the governing
  stiffness including gravity work.
- `energy_check_respects_capacity_margin` derives the gravity-adjusted
  capacity speed, accepts just below it, rejects just above it, and rejects
  the higher speed that the old raw `½kx²` capacity would have accepted.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
landing_gear filter                                    15 passed
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
determinism_regression_tests                           8 passed; all three baselines unchanged
full --lib suite                                       1511 passed, 7 failed, 1 ignored
```

The 7 full-suite failures are the unchanged missing terrain-payload tests.
No device frame is claimed.

## Changed files

- `src/domain/services/landing_gear.rs` — gravity-inclusive sizing/capacity and
  regression tests.
- `openspec/specs/staging-recovery/spec.md` — landing-gear energy scenario.
- `docs/scientific_correctness_audit.md` — SC-34 record.
