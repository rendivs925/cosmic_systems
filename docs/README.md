# Documentation index

Start with the status page, then pick the area you are changing. The code and
`openspec/` are authoritative; a document that disagrees with them is out of
date.

## Status and evidence

- [`progress/README.md`](progress/README.md) — current state, what is verified,
  what is blocked.
- [`progress/DASHBOARD.md`](progress/DASHBOARD.md) — task counts and the
  remaining defects of the realism programme.
- [`progress/MASTER_ROADMAP.md`](progress/MASTER_ROADMAP.md) — the 45 realism
  tasks with acceptance evidence.
- [`progress/VISUAL_EVIDENCE.md`](progress/VISUAL_EVIDENCE.md) — frames and the
  commit each was taken at.
- [`progress/PERFORMANCE_BASELINES.md`](progress/PERFORMANCE_BASELINES.md) —
  timings and the machine they came from.
- [`progress/OPENSPEC_MAP.md`](progress/OPENSPEC_MAP.md) — task to requirement
  mapping and the known requirement gaps.

## System documentation

- [`scientific_solar_system_fidelity.md`](scientific_solar_system_fidelity.md) —
  ephemeris coverage, frames, time scales and their limits.
- [`scientific_correctness_audit.md`](scientific_correctness_audit.md) — what is
  physically verified, what is approximate, and why.
- [`android.md`](android.md) — Termux/NDK build, GameActivity, mobile UI rules,
  startup log reference.
- [`education.md`](education.md) — which displayed values are authoritative,
  which are presentation choices, and how the info card is built.
- [`datasets/`](datasets/) — one file per dataset: source, licence, epoch,
  checksum, and the code path that consumes it.
- [`measurement/offscreen_capture.md`](measurement/offscreen_capture.md) —
  reproducible frames without a swapchain.
- [`measurement/device_verification.md`](measurement/device_verification.md) —
  install, log lines and frames that accept or reject a presentation change.
- [`measurement/terrain_diagnostics.md`](measurement/terrain_diagnostics.md) —
  diagnostic render modes and their encoding.
- [`measurement/cloud_capture_v1.md`](measurement/cloud_capture_v1.md) — cloud
  capture recipes.

## Design references

These are long-form studies. They explain models and intended structure; they
are not maintained line by line against the code, so verify names and constants
in the source before relying on them.

- [`technical_specification_photorealistic_procedural_3d_cloud_engine.md`](technical_specification_photorealistic_procedural_3d_cloud_engine.md)
- [`procedural_3d_tree_engine_technical_specification.md`](procedural_3d_tree_engine_technical_specification.md)
- [`erosion_preprocessing.md`](erosion_preprocessing.md)
- [`technical_modules/`](technical_modules/) — six terrain/rendering design
  studies.
- [`rocket_external_asset_provenance.md`](rocket_external_asset_provenance.md)

## Historical reports

Kept for the reasoning and the measurements, not as current guidance:

- [`shadow_stability_investigation.md`](shadow_stability_investigation.md)
- [`native_release_performance_audit.md`](native_release_performance_audit.md)
- [`phase17_performance_baseline.md`](phase17_performance_baseline.md)
- [`phase18_domain_boundary_audit.md`](phase18_domain_boundary_audit.md)
- [`structural_refactor_report.md`](structural_refactor_report.md)
- [`ground_tower_vegetation_repair.md`](ground_tower_vegetation_repair.md)
- [`plans/`](plans/) — dated plans and aspirational roadmaps.
- [`archive/`](archive/) — superseded documents and legacy plans.

## Requirements

- `openspec/specs/` — one directory per capability.
- `openspec/changes/` — active work; each has a proposal, design, spec deltas
  and a task list.
- `openspec/changes/archive/` — completed changes.

The `openspec` CLI is not installed in this checkout. The artifacts are plain
Markdown and are edited in place, so `openspec` shell commands in the skills do
not run here.
