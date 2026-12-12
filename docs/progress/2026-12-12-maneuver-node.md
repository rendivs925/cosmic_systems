# 2026-12-12 — Maneuver-node value object (MVP task 6.2)

Scope: `src/domain/services/trajectory.rs` and the `spaceflight-game-mvp`
change. Pure domain; no ECS, input, or rendering.

## What changed

- `ManeuverDirection` covers the six directions the orbital-mission-planning
  spec requires: prograde, retrograde, normal, anti-normal, radial-in and
  radial-out.
- `ManeuverNode` carries the execution time, direction and delta-v magnitude.
  `resolve_delta_v_mps` builds the local frame from the vehicle state relative
  to the central body and returns `None` when the normal frame is undefined
  (a radial state has no orbit plane).
- `GravityBody` gained `velocity_mps` and `with_velocity`, so prograde and
  radial directions are body-relative when the prediction frame is not
  body-centred. Existing constructors keep a zero body velocity.
- `predict_patched_conics_with_node` resolves the direction at the exact burn
  state and reuses the existing impulse loop. A node whose direction has no
  frame returns `ManeuverPredictionError::UnavailableDirection`.

## Evidence

Measured on this host (aarch64 Android target, version 0.3.42):

| Check | Result |
| --- | --- |
| `trajectory` | **18 passed** (5 new maneuver-node tests) |
| Full `--lib` suite | **1456 passed, 7 failed, 1 ignored** |
| `cargo fmt --check` | clean |

The 7 failures are the absent `earth_etopo2022_30s_ice_surface_cs2048_v3.csdem`
payload, unchanged from the previous tree. The five new tests cover the six
directions, a moving central body, the radial-state normal rejection, the
post-burn velocity, and invalid/out-of-horizon nodes.

## Remaining

- Task 6.3: map interactions to place, edit and delete a node.
- Task 6.4: burn-window cueing and execution through the command-arbitration
  boundary.
- Task 6.6 still needs marker-geometry and physical-execution regressions; the
  maneuver-prediction regressions now exist.
- No device or visual verification; this change has no presentation surface.
