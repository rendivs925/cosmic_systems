# Earth MVP mission catalog (MVP task 5.1) — 2026-12-07

Scope: mission definitions and progression prerequisites as data. Objective
evaluation against flight state and runtime wiring are tasks 5.2–5.3.

## Data

`assets/configs/missions/mvp_missions.ron` ships one linear Earth chain:

| Mission | Prerequisite | Objective | Score | Reward |
| --- | --- | --- | --- | --- |
| `reach_space` | — | altitude ≥ 100 km | 100 | `separator_1` |
| `achieve_orbit` | `reach_space` | periapsis ≥ 160 km, apoapsis ≤ 260 km, period ≥ 5200 s | 250 | `payload_sat`, `fairing_1` |
| `deploy_satellite` | `achieve_orbit` | the orbit band plus payload deployment in it | 500 | `legs_1` |
| `recover_capsule` | `deploy_satellite` | touchdown ≤ 15 m/s, tilt ≤ 25° | 750 | — |

`allowed_parts` is progressive: each mission allows the parts available at that
point, and every reward unlocks a part the next mission allows. The values are
simulator design figures for the fictional small-lift stack, not
source-verified mission data.

## Domain

`src/domain/game/mission_catalog.rs`:

- `MissionCatalog::new` rejects an empty catalog, duplicate ids, invalid
  definitions, unknown prerequisites, and prerequisites that do not appear
  earlier (so the MVP order is well defined and cycles are impossible).
- `get`, `is_unlocked(id, completed)` and `available(completed)` implement the
  prerequisite rule; the domain remains free of Bevy and IO.

## Loading

`src/application/mission_catalog.rs` mirrors `part_catalog`: it resolves
`assets/configs/missions/mvp_missions.ron` through the shipped-asset policy,
parses RON, and fails fast with `Io` / `Parse` / `Invalid` errors.

## Tests

Six tests:

- domain: linear chain unlocks in order; duplicate/unknown/forward
  prerequisites rejected; empty catalog rejected;
- application: shipped catalog loads in the expected order and locks the later
  missions; every allowed and rewarded part exists in the shipped part catalog
  and every reward is allowed by the next mission; the four milestone objective
  shapes are present.

## Next

Task 5.2 implements pure evaluators from authoritative rocket/orbital/payload/
contact state, using these objectives as data. Task 5.3 wires results to HUD,
rewards and debrief.
