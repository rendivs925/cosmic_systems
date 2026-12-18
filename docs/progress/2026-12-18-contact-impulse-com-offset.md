# 2026-12-18 — Contact impulse lever arm and geometric-origin velocity

Scope: continue the reference-frame / rigid-body reference-point audit. The
contact crash impulse treated the assembly geometric origin as the center of
mass and updated the geometric-origin velocity as if it were the center-of-mass
velocity. Fix the impulse path and record the remaining translational-coupling
limitation explicitly.

## Confirmed defect fixed

`RocketDynamicsState::position_m` and `velocity_mps` are the **assembly
geometric origin** (the stack center) and its velocity: contact uses
`position_m + orientation * lower_extent_body_m` and its velocity includes
`omega × lower_extent`; stage separation converts COM velocities to and from
origin velocities using `center_of_mass_m`. Both `contact_normal_impulse` and
`apply_contact_impulse` are documented as taking an offset from the **center of
mass**.

The crash path in `resolve_ground_contact` passed `lower_offset_world_m`
(offset from the geometric origin) and then let `apply_contact_impulse` add
`J/m` directly to `velocity_mps`. For a nonzero COM offset and/or rotated body
this used the wrong lever arm in `τ = q × J` and omitted the coupling
`−Δω_world × c_world` between the COM velocity change and the geometric-origin
velocity. A COM offset of a few metres changes the effective inertia/lever arm
by that offset, and the missed origin-velocity term is of order
`|Δω| · |c|`.

**Fix.**
- `apply_contact_impulse` now adds the angular impulse to body angular velocity
  and removes `Δω_world × c_world` from `velocity_mps`, keeping the state
  convention `velocity_mps = geometric-origin velocity`. The linear impulse
  still changes COM momentum by `J/m`.
- `resolve_ground_contact` now passes
  `lower_offset_world_m - orientation * center_of_mass_m` to both impulse
  functions as the lever arm from the center of mass.
- `RocketDynamicsState` docs now state the geometric-origin position/velocity
  convention, locate the COM, and note that torque accumulators are about the
  COM.

**Regression test.**
`domain::services::rocket_dynamics::tests::contact_impulse_uses_com_lever_arm_and_preserves_origin_velocity_convention`
uses a non-identity attitude, nonzero COM offset and nonzero spin. It verifies
the exact body-frame angular impulse, the geometric-origin velocity update
including `−Δω_world × c_world` (1e-9 tolerance), zero contact normal speed
after the impulse (1e-9 m/s), and a decrease in physical kinetic energy
`½m|v_C|² + ½ω·Iω`. The previous implementation fails the lever-arm and
origin-velocity assertions.

The existing zero-COM and along-normal regression tests still pass. No
committed ascent/gravity-turn/insertion baseline changed; all full-suite
baseline tests still pass.

## Recorded residual (fixed later same day)

**Superseded:** fixed by `integrate_rigid_body` in
`docs/progress/2026-12-18-coupled-rigid-body-integration.md`. The original
residual record is kept below for history.

`integrate_translation` advances the geometric-origin velocity by `F/m`. For a
rigid body whose state is the geometric origin, the exact equation is

```text
a_origin = F/m − α_body→world × (R·c) − ω_world × (ω_world × (R·c))
```

where `c = center_of_mass_m`. The current integrator omits the rotational
coupling terms when `center_of_mass_m` and/or angular rate are nonzero. For
steady attitude rates and a modest COM offset this is small, but it is not
identically zero during pitch-over, tumbling, staging mass changes, or high-rate
rotation. Correcting it changes the authoritative fixed-step trajectory and
every committed flight baseline, so it is recorded here rather than bundled
into this focused contact fix. It requires a dedicated change with baseline
re-recording and landing/recovery re-verification.

Also recorded: `kinetic_energy_j` in the domain test helper is the COM-velocity
form and is only exact when `center_of_mass_m = 0` or the COM velocity is
passed; the new regression test uses the full rigid-body kinetic energy with
`v_C = v_O + ω × c`.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
cargo_android.sh check --tests --features dem          clean
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
contact_impulse filter                                 3 passed
full --lib suite                                       1499 passed, 7 failed, 1 ignored
scripts/validate_ephemeris.sh                          15 passed, 0 failed, 0 unverified
```

The 7 failures remain exactly the known missing terrain-payload tests.

## Changed files

- `src/domain/services/rocket_dynamics.rs` — COM-frame impulse update, origin
  velocity correction, state docs, regression test.
- `src/infrastructure/bevy_adapters/rocket/contact/mod.rs` — pass COM lever arm
  to crash impulse.
- `.opencode/skills/reference-frames-and-precision/SKILL.md` — state-origin vs
  COM convention rule.
