# Player command authority (MVP task 2.1) — 2026-12-06

Scope: pure game-domain command ownership. No Bevy system, input binding or
actuator behaviour is wired yet; those are tasks 2.2–2.5.

## Why this exists

`RocketCommands` is currently written by guidance and read by control and
actuation. Direct control, partial assists and autopilot cannot all write it
without depending on ECS schedule order, and a UI or assist must never mutate
`RocketPhysicsState`. The design already requires one arbitration step upstream
of the command buffer (`openspec/changes/spaceflight-game-mvp/design.md`,
"Explicit Command Arbitration").

## What was added

`src/domain/game/command_authority.rs`:

- `CommandAxis` — throttle, pitch, yaw, roll, and body-frame RCS X/Y/Z, with a
  stable index and normalized range (throttle `0..=1`, the rest `-1..=1`).
- `CommandSource` — player, assist, autopilot.
- `FlightControlMode` — the three documented authority modes.
- `CommandProposal` — one source's optional value per axis. An unset axis means
  "hold", not zero.
- `CommandAuthority` — mode, one owner per axis, `set_axis_owner` for partial
  assists, and `arbitrate`.
- `ResolvedCommands` — the winning value and owner per axis.
- `CommandProposalError` — duplicate source, non-finite owner value, owner value
  outside the axis range.

## Ownership policy

| Mode | Player | Assist | Autopilot |
| --- | --- | --- | --- |
| Direct | all axes | ignored | ignored |
| Assisted | throttle, RCS X/Y/Z | pitch, yaw, roll | ignored |
| Autopilot | ignored | ignored | all axes |

`set_axis_owner` can return a single axis (for example roll) to the player
without introducing a fourth mode. Switching mode restores that mode's default
owners, so an override cannot leak across a mode change.

Proposals from non-owners are ignored, not rejected: guidance and assists keep
computing in direct flight, but cannot move the vehicle. Owner values are
validated before they reach control or actuation; actuator deflection, slew,
gimbal and RCS torque limits stay authoritative in `services::actuation`.
An owner that omits an axis leaves it unset, so the consumer holds it instead of
silently mixing in another source.

## Tests

Nine unit tests in the module:

- direct mode ignores assist/autopilot while resolving player commands;
- assisted mode keeps player throttle and RCS translation and takes attitude
  from the assist;
- autopilot owns every axis;
- an owner without a request holds rather than falling back;
- a single axis can be returned to the player;
- mode switches restore default owners;
- duplicate source proposals are rejected;
- an invalid non-owner proposal cannot affect direct flight;
- owner values are range and NaN validated.

`cargo clippy --features dem --all-targets -- -D warnings` passes.

## Next

Task 2.2 adds the per-rocket component and one FixedUpdate arbitration system
ahead of `control_system`, converting `ResolvedCommands` into the existing
`RocketCommands` fields. No physical quantity changes here.
