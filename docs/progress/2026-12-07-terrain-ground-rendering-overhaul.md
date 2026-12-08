# Terrain ground and shoreline overhaul

Date: 2026-12-07

Scope: planetary terrain presentation only. Atmosphere, clouds, orbital
presentation, rocket physics, staging, telemetry, HUD and cameras are unchanged.

## Audit findings

The checkout already owns a cube-sphere quadtree, a measured Earth CSDEM, an
erosion/hydrology field, asynchronous patch streaming, per-patch surface maps,
a layered PBR material and a water cap (`terrain-overhaul-audit.md`). The work
here extends those owners; it does not add a second terrain generator or cache.

The device log at `git 4d0ec7e` showed:

```text
terrain: ... visible=159 ... mib=63.6/80.0 ... pkgs=0 lods={...,10:20,11:15,12:4}
terrain_render: patches=221 ... water=155 water_visible=155
```

Three facts follow from that log and the offline terrain probes:

1. `water=155` of 221 visible patches is normal on a coastal launch, but the
   water cap emitted **whole triangles** when only one corner was wet. At LOD 8
   one triangle can span more than a kilometre, so the coast was quantized into
   angular water/foam polygons that read as isolated lakes and pale strips on
   measured land.
2. `pkgs=0` means no regional DEM, imagery or land-cover payload is installed.
   Earth is on the resident 5 km/texel ETOPO1 fallback. Material refinement only
   began at LOD 11, so 5–50 km ground had the global overview alone and a flat
   green wash was the expected result of the data, not a missing shader.
3. The same budget line stops at visible LOD 12 while the requested focus is 14.
   The streaming estimator charged a full vegetation mesh to every fine patch,
   including the 155 ocean patches that cannot build one.

An offline probe of the authoritative source at 40 km around KSC found 40,273 of
65,536 samples at or below the datum (coastal ocean and marsh), and a height span
of only 67.6 m. The same probe around Vandenberg spanned 610.7 m. This confirms
that some "flat green" frames are the real coastal plain, not a lost height
field.

## Changes

### 1. Ocean shoreline is clipped at the waterline

`water_mesh_for_patch` now:

- classifies every vertex against the source datum (with a micrometre tolerance
  only for floating-point norm noise);
- emits a triangle whole only when all three corners are ocean;
- clips a mixed triangle with a Sutherland-Hodgman pass and appends new vertices
  on the sea-level sphere;
- emits a lake triangle only when all three corners carry source lake depth.

The clip is presentation-only. Terrain height, collision, radar altitude and
physics still sample the unchanged source. This removes the coarse-LOD water
wedges without changing the coastline authority.

### 2. Humid lowlands are no longer planet-wide beaches

`surface_appearance` used a 0–4 m elevation ramp for sand. Every humid coastal
plain therefore became beige regardless of moisture. A beach is now a narrow,
dry, gentle strip:

```text
beach = (1 - smoothstep(0, 1.5 m, elevation))
      * (1 - smoothstep(0.30, 0.60, moisture))
      * (1 - smoothstep(20, 40 deg, slope))
```

Dry low ground still trends to sand/desert; a wet marsh or rainforest lowland
stays vegetation.

### 3. Mid-distance source-derived albedo tier

The close surface map (128² albedo + normal) still starts at LOD 11. A new
colour-only 32² map covers LOD 5–10:

- generated in the existing terrain worker from the same `sample_patch_material`
  law as the close map;
- uses overview height, moisture and slope so 250 m detail cannot alias in a
  32² texel;
- is cached with the patch, released on eviction and charged in
  `estimated_patch_bytes`;
- is a tint over the global overview, never a replacement.

The shader gained a separate `local_albedo_weight`, so the coarse tier can tint
albedo without applying the neutral normal map or changing roughness.

### 4. Global albedo sampling and filtering

- The global overview is now sampled from the body-fixed direction with an
  equirectangular function, not from interpolated per-vertex UVs. A triangle
  crossing the antimeridian no longer interpolates a full texture width.
- The globe albedo receives a full sRGB mip chain once it loads. The asset
  loader supplies one level; distant terrain otherwise aliased into moving
  moiré.

### 5. Water-aware vegetation budget

`estimated_patch_bytes_for` subtracts the vegetation reservation only when a
conservative 5×5 sample of the patch is entirely below the source datum. The
same estimate is used for selection and for `PatchManager::request`, so the
published budget stays consistent. Geometry and material maps are still charged
in full.

This is the accounting change the prior audit identified; it does not claim the
LOD-13/14 ceiling is gone. The current selection test still stops at LOD 12
because the balance closure for the near land path exceeds the 80 MB test
budget. The change removes a large, real over-reservation on ocean patches and
makes the remaining limit honest.

## Tests

New or updated:

- `ocean_cap_stays_on_the_datum_across_a_sloped_shore` now proves mixed
  triangles are clipped and not emitted whole.
- `humid_lowland_is_not_a_planet_wide_beach` proves wet lowland is vegetation,
  dry lowland tends to sand, and a dry beach is still sand.
- `coarse_albedo_is_bounded_and_ships_a_mip_chain` checks 32², the full mip byte
  layout and non-constant colour.
- `coarse_albedo_tier_is_bounded_and_hands_off_to_the_close_maps` pins the LOD
  5–10 / 11 handoff.
- `global_albedo_is_sampled_from_the_body_direction` pins the antimeridian fix.
- `ocean_patches_do_not_reserve_an_unbuildable_vegetation_mesh` proves ocean
  patches save exactly the vegetation tier while land keeps it.
- `vegetation_budget_applies_only_to_close_range_patches` was updated to include
  the coarse map in mid-distance patches.

Result: `1395 passed, 7 failed, 2 ignored`. The seven failures are the same
dataset/budget failures recorded before this change: Papua regional payload
tests, the global imagery transect, the KSC weight-map continuity, and the
prelaunch LOD-12 assertion. No new failure was introduced.

`cargo fmt --check` passes. `cargo clippy --features dem -- -D warnings` passes.

## Remaining limits

- No device frame was produced on this host (Android/Termux, no display, no adb).
  The visual claims above are code- and test-level; the next device run must
  confirm the coastline and mid-distance colour.
- No regional elevation, imagery, land-cover or soil package exists in this
  checkout (`pkgs=0`). Flat coastal lowlands will still look flat because the
  measured source is 5 km/texel; procedural colour cannot recover geography that
  is not in the data.
- LOD 13/14 at the pad remains blocked by the 80 MB budget's balance closure.
  The water-aware accounting is a prerequisite, not a complete fix.
- Erosion and hydrology are baked lazily unless persisted `.ero` tiles exist;
  none ship here.

## Device regression at 07bdb5d and its fix

The first device run of `07bdb5d` (`cosmic_startup.log`) showed two new costs:

```text
perf: fps=4.2 low_fps=0.3 avg_ms=238.10 p95_ms=3003.75 ...
clouds: scale=0.70 fps=2.5
entry: android_main (version 0.3.42, git 07bdb5d)
```

The 3-second p95 was the globe-albedo mip chain being generated inside
`Update`. The sRGB box filter decodes and re-encodes every channel with
`powf`; a 4096x2048 mobile albedo is about 11 million texels, so the render
thread blocked for ~3 s. It is now built on the async compute task pool: the
frame clones the base level once, polls the job, and uploads the finished
chain. Nothing blocks on it.

The sustained drop to 2.5 fps happened as LOD 5-10 patches began streaming.
Two new runtime paths were sampling the full authoritative surface on the
render thread:

- `patch_has_land` called `surface_class`, whose default samples `height_m`
  and therefore builds erosion/hydrology tiles. The quadtree traversal invokes
  that closure for every split candidate and every balance sibling, so LOD
  selection itself started generating erosion tiles. The test is now a 5x5
  overview-height comparison (side-effect free) and is memoized per
  reconciliation.
- The 32^2 coarse albedo sampled `river_strength` per texel, which likewise
  builds erosion tiles. A 32^2 map cannot resolve a ~200 m channel, so the
  coarse tier now passes zero hydrology; the close-range map keeps it.

The mip job is still one-time CPU work, but it no longer belongs to a frame.
The land test and coarse map no longer touch hydrology on the render thread.
