# 2026-12-20 — Payload release preserves ablated mass loss

Scope: audit `apply_payload_deployments` in
`src/infrastructure/bevy_adapters/rocket/payload.rs` against the shared
active-vehicle mass-property authority.

## Defect

The payload release removed the payload mass from the active stage dry mass
and refreshed the vehicle rigid-body properties with:

```rust
rocket.refresh_attached_mass_properties(&propulsion, geometry, 0.0);
```

`ActiveVehicleMassPropertiesInput::calculate` computes the active vehicle mass
as the attached stage inventory minus `ablation_mass_loss_kg`. Passing zero
therefore restored any TPS mass already lost to ablation when the payload
separated, changing `mass_kg`, `inertia_body`, and `center_of_mass_m` even
though ablation had not changed. Every other mass-refresh call site
(consumption, staging, booster/fairing separation, ablation) forwards the
authoritative ablation mass loss.

## Fix

The payload release query now reads `Option<&AblationState>` and passes
`ablation.map_or(0.0, |state| state.mass_loss_kg)` to
`refresh_attached_mass_properties`.

## Regression coverage

`payload_release_preserves_ablated_mass_loss_in_vehicle_properties` attaches an
`AblationState` with `mass_loss_kg = 50.0` to the release fixture, computes the
expected mass from a copy of the propulsion state after the 400 kg payload
removal and `mass_properties(geometry, 50.0)`, then runs the release system and
asserts `rocket.dynamics.mass_kg` matches within `1e-3`. The old path
recomputed with zero loss and was 50 kg heavier.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
payload filter                                         22 passed, 2 known missing-payload terrain tests failed
full --lib suite                                       1527 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests; the
payload filter's two failures are the same known terrain source tests matching
the word "payload". All three committed flight baselines pass unchanged. No
device frame is claimed.

## Changed files

- `src/infrastructure/bevy_adapters/rocket/payload.rs` — forward ablation loss
  into mass refresh and add regression test.
- `openspec/specs/rocket-dynamics/spec.md` — payload-release mass-loss scenario.
- `docs/scientific_correctness_audit.md` — SC-48 record.
- `docs/progress/2026-12-20-payload-ablation-mass.md` — this record.
