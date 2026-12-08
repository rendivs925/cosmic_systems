# Terrain preprocessing: shipped erosion tiles and coarse-LOD policy

Date: 2026-12-08

Scope: planetary terrain only. Atmosphere, clouds, orbital presentation, rocket
physics, staging, telemetry and UI are unchanged.

## Why

`docs/erosion_preprocessing.md` already documented the largest runtime
generator: coarse planetary cover sampled the full erosion field, so a
planet-wide LOD traversal simulated thousands of 2° tiles and thrashed the
64-tile resident cache. The 2026-12-07 audit also left two accidental render-
thread samplers.

This change moves that work out of the runtime wherever the rendered mesh cannot
show the result, and ships the deterministic near-field tiles the launch views
actually read.

## What is preprocessed now

| Data | Before | Now |
| --- | --- | --- |
| Erosion/hydrology tiles | simulated on first touch; whole-globe coarse cover thrashed the cache | 124 deterministic tiles for the eight launch regions ship in `assets/large_files/terrain/erosion/`; runtime opens them read-only after the writable cache |
| Coarse rendered heights (LOD ≤ 9) | sampled the eroded raster and built tiles | preprocessed measured base only (`mesh_height_m`) |
| Coarse mesh preparation | `prepare_sample` built one tile per requested patch | `prepare_mesh_sample` skips the tile when the mesh will not sample it |
| Coarse lake surfaces | `lake_depth_m` per water vertex rebuilt the raster | `mesh_lake_depth_m` returns zero below LOD 11 |
| Globe albedo mips | built on the render thread (3 s freeze) | built once on the async task pool (previous commit) |

## Coarse-LOD policy

`ErodedTerrainSource::mesh_height_m` now carries an LOD weight:

- LOD ≤ 9: exactly the preprocessed base height.
- LOD 10: smoothstep blend into the eroded field.
- LOD ≥ 11: the full eroded field.

The standard erosion tile samples about every 3.4 km; a LOD 9 patch is about
19.5 km wide, so the raster was never representable there. LOD 11 is about
4.9 km and can show it. The blend prevents a step at the handoff.

This is the documented `mesh_height_m` presentation contract, not a change to
the terrain authority. `height_m`, collision, radar altitude, and physics keep
the full eroded surface at every LOD. `mesh_lake_depth_m` uses the same
full-detail threshold because a lake below it cannot be resolved.

Coarse surface maps already used overview height/moisture/slope and zero river
strength. The budget land test already uses overview height. Together these mean
whole-globe cover no longer constructs an erosion raster in any presentation
path.

## Shipped pack

| Property | Value |
| --- | --- |
| Location | `assets/large_files/terrain/erosion/<signature>/` (provisioned like the CSDEM; `assets/large_files/` is gitignored) |
| Quality | `standard` (runtime default) |
| Regions | KSC + LC-39A, Starbase, Vandenberg, Wallops, Kourou, Baikonur, Mahia, Papua |
| Padding | 3° around each site (≥ 300 km at the equator) |
| Tiles / size | 124 tiles / 8.3 MiB |
| Signature | checked by `shipped_erosion_prebake_matches_the_runtime_signature` |

`build.rs` already enumerates `assets/large_files` recursively, so the Android
entry stages the pack with the other shipped data. `erosion_store` attaches it
as a read-only fallback; the writable cache stays the only write target and
runtime misses are never written into the shipped tree. With no writable cache
directory (an Android process without `HOME`), the store opens the pack
read-only and keeps misses in memory.

The bake tool now uses `resolved_earth_dem()` instead of the preferred
ETOPO2022 path. This checkout ships the verified ETOPO1 fallback, so the tool
previously failed before baking anything. The tool and runtime now bake from the
same selected base.

## Validation

- `coarse_mesh_uses_the_preprocessed_base_not_an_erosion_tile`
- `coarse_mesh_preparation_does_not_build_a_tile`
- `coarse_patches_do_not_query_lake_depth`
- `fine_mesh_still_uses_the_eroded_surface`
- `shipped_pack_is_a_read_only_fallback` (fallback reads, writable misses stay
  out of the pack, a read-only store never writes)
- `shipped_erosion_prebake_matches_the_runtime_signature`

`cargo fmt --check` and Android clippy pass. Full suite: **1404 passed, 7 known
dataset/budget failures, 2 ignored**. The seven are the same pre-existing Papua
payload, imag*ery transect, KSC weight-map and prelaunch-LOD failures.

## Remaining limits

- A cache miss away from a launch region is still simulated inline on the
  terrain worker. It is bounded and no longer part of coarse cover, but moving
  it fully off the worker is not done.
- Vegetation at LOD 8–10 still reads the authoritative gate signals so accepted
  trees nest across LODs. At the shipped sites those reads hit the prebaked
  pack; elsewhere they remain the bounded runtime tile use.
- Patch surface maps (albedo, normal, layer weights, occlusion) are still
  generated per patch. They are deterministic and cacheable, but a nine-site
  pack is roughly 100+ MiB; that needs a measured quality decision before it
  ships.
- No device frame is available on this host. The device log must confirm the
  startup hash and the absence of the earlier 3 s stall.
