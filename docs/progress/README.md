# Project status

Current as of `c43e98d` (2026-12-01, version 0.3.19).

## Where the project is

A single Rust + Bevy simulator with three modes over one shared domain. The
45-task planetary-realism programme in [`MASTER_ROADMAP.md`](MASTER_ROADMAP.md)
is closed: every task has a requirement, tests, and a named frame or
measurement. Current work is the OpenSpec change
[`planetary-realism-next`](../../openspec/changes/planetary-realism-next/tasks.md).

## Current work

| Lane | State |
| --- | --- |
| 1. Solar-map atmosphere shells | Implemented; static gate passed |
| 2. Android shadow parity | Implemented; static gate passed; device check pending |
| 3. Storms and lightning | Implemented; static gate passed; storm frame pending |
| 4. Cloud lighting (single/multi phase split) | Implemented; the temporal history pass is blocked on a render-graph node |
| 5. Ground contact occlusion | Implemented; static gate passed; device frame and frame-time check pending |

No lane is marked verified until a device frame or log line exists. The exact
acceptance step for each is in the task list.

Static gate at `95d4283`: `cargo fmt --check` and
`cargo clippy --target aarch64-linux-android --all-targets --features dem` pass.
Shader imports, uniform layouts and the lightning deck guard have tests. The
library suite is blocked here by the missing
`assets/large_files/terrain/earth_etopo2022_30s_ice_surface_cs2048_v3.csdem`
payload, which is a dataset gap, not a code failure.

## What is verified

- **Flight:** ascent, LEO insertion, staging, entry and three downrange deck
  landings are regression-locked with recorded summary values.
- **Rendering:** the ten-scene matrix in [`visual_matrix.json`](visual_matrix.json)
  passes on the reference capture path. [`VISUAL_EVIDENCE.md`](VISUAL_EVIDENCE.md)
  records the commit for every frame.
- **Science:** ephemerides, frames and time scales are documented in
  [`../scientific_solar_system_fidelity.md`](../scientific_solar_system_fidelity.md);
  known approximations are in
  [`../scientific_correctness_audit.md`](../scientific_correctness_audit.md).
- **Performance:** measured baselines and the machine are in
  [`PERFORMANCE_BASELINES.md`](PERFORMANCE_BASELINES.md). A performance claim
  without a row there is not a measured claim.

## What is not verified here

This checkout is the Android/Termux host (`aarch64-linux-android`) with no
display and no adb. Native windowed modes cannot run; visual checks require an
APK install and the startup log. Tests that read `assets/large_files/terrain/`
fail when the payload is absent — a missing dataset, not a code regression.

## Evidence

- Counts and open defects: [`DASHBOARD.md`](DASHBOARD.md)
- Task acceptance detail: [`MASTER_ROADMAP.md`](MASTER_ROADMAP.md)
- Frames and their commits: [`VISUAL_EVIDENCE.md`](VISUAL_EVIDENCE.md)
- Timings: [`PERFORMANCE_BASELINES.md`](PERFORMANCE_BASELINES.md)
- Task to requirement mapping and requirement gaps: [`OPENSPEC_MAP.md`](OPENSPEC_MAP.md)

The narrative recovery journal that produced the closed programme is archived at
[`../archive/legacy/progress-journal-2026-11-14.md`](../archive/legacy/progress-journal-2026-11-14.md).
