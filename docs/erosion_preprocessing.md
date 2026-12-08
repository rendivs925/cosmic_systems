# Erosion Preprocessing

Earth's erosion and hydrology field is a deterministic, pure function of the
measured base terrain, the erosion configuration, and the tile key. It can
therefore be simulated once and reused instead of re-baked at runtime. This
document describes the offline bake tool, the on-disk cache it writes, and the
known limitations.

## Why it exists

Terrain mesh generation samples height at every vertex of every patch,
including coarse LOD patches that span whole cube faces. Building the coarse
planetary cover therefore samples thousands of distinct 2-degree erosion tiles
across the whole globe. The runtime tile cache holds only
`ErosionConfig::cache_max_tiles` (64 by default) rasters, so most of those tiles
are evicted and re-simulated. Persisting them removes that repeated CPU cost.

## Quality presets

| Preset | Resolution | Droplets | Thermal iters | Cache tiles |
|---|---:|---:|---:|---:|
| `standard` | 64 | 3,500 | 3 | 64 |
| `high` | 128 | 12,000 | 5 | 96 |
| `ultra` | 256 | 48,000 | 8 | 128 |

Presets change only how finely the *same* deterministic field is sampled and
how many hydraulic droplets are simulated. They do not change the terrain
authority, and higher settings are not evidence of greater physical realism.

At a 2-degree tile, `ultra`'s 256 samples are about **870 m apart near the
equator**. It is a denser erosion grid, not landing-scale detail.

## Bake tool

```sh
cargo run --release --features dem --bin erosion_bake -- \
  --cache <dir> [--quality standard|high|ultra] [--max-bytes <n>] \
  [--all | --region <lat_min> <lat_max> <lon_min> <lon_max>]
```

Example (Papua launch region):

```sh
cargo run --release --features dem --bin erosion_bake -- \
  --cache ~/.cache/cosmic_systems/erosion --quality high --region -10 -4 138 142
```

The tool prints estimated bytes, per-100-tile progress, and a final
`baked`/`reused`/`total`/`write_failures` summary. Re-running with the same
configuration reuses only tiles that still decode *and* whose base probe matches
the live DEM; a corrupt or stale tile is re-baked. `--max-bytes` bounds the cache
directory; the oldest tiles (by mtime) are pruned first when it is exceeded, and
the ceiling is re-applied as tiles are written so a long run stays bounded.

## Runtime cache

| Variable | Meaning |
|---|---|
| `COSMIC_SYSTEMS_EROSION_QUALITY` | `standard` (default), `high`, or `ultra`. Must match the bake. |
| `COSMIC_SYSTEMS_EROSION_CACHE` | Cache directory, or `off` to disable persistence. Defaults to `$XDG_CACHE_HOME/cosmic_systems/erosion` or `$HOME/.cache/cosmic_systems/erosion`. |
| `COSMIC_SYSTEMS_EROSION_CACHE_MAX_BYTES` | Disk ceiling; default 4 GiB. |

## Tile identity and validation

Each tile stores a **bake signature** (every configuration field that changes
the raster, plus a DEM-path namespace) and a **base probe** (a 4x4 grid of
pre-erosion base heights across the tile). A cached tile is used only when:

- the file magic/version and signature match;
- the stored tile key and bounds agree with the request;
- the payload checksum and file length are correct;
- all channel values are finite and moisture is within `[0, 1]`;
- the base probe still matches the live base.

Any failure is treated as a miss and the runtime re-bakes. Writes are atomic
(write to a unique temp file, then rename) and are **not** `fsync`ed: this is a
regenerable cache, so losing the newest tiles on a crash is acceptable, while
syncing thousands of tiles would dominate bake time.

## Known limitations

- **The base probe is not a content hash.** A base that changes only between the
  sampled grid points would not be detected. It is a practical staleness guard,
  not a cryptographic guarantee.
- **Cache misses still do synchronous I/O** in the height-query path: a miss
  reads the tile file (or simulates the tile) inline. Moving loading and
  generation fully off the physics path is not yet done.
- **Coarse LODs no longer sample erosion.** Rendered cover at LOD 9 and below
  uses the preprocessed base, so persistence is only needed near the camera.
  The remaining whole-planet cost is per-patch base height sampling.
- **Quality presets do not create real-world detail.** Higher resolution only
  refines the synthetic erosion of the measured base. Landing-scale realism
  requires measured high-resolution data, not a denser erosion grid.
- **Old signature directories are never deleted.** Changing quality or DEM
  creates a new namespace; the previous one remains until removed manually.

## Shipped launch-region pack

The build ships preprocessed tiles for every site that carries a presented
launch facility, so the near field at those sites never simulates erosion:

```
assets/large_files/terrain/erosion/<signature>/
```

Current pack: `standard` quality, eight distinct regions (KSC and LC-39A share
one), 3° padding around each site, **124 tiles / 8.3 MiB**. Android stages the
tree with the other shipped assets, and `build.rs` enumerates it recursively.

The runtime opens the writable cache first and attaches the shipped pack as a
read-only fallback. A tile found there is validated exactly like a cache tile
(signature, key, bounds, checksum, base probe). A miss is still simulated on the
worker; it is never written into the shipped pack. If the process has no
writable cache directory (an Android process without `HOME`), the store opens
the pack read-only and keeps runtime misses in memory for that session.

Rebake after changing the DEM, erosion configuration, or site list:

```sh
for region in \
  "25.8 31.8 -83.6 -77.6" \
  "22.99 29.00 -100.16 -94.16" \
  "31.74 37.74 -123.57 -117.57" \
  "34.94 40.94 -78.47 -72.47" \
  "2.24 8.24 -55.77 -49.77" \
  "42.97 48.97 60.31 66.31" \
  "-42.26 -36.26 174.86 180.0" \
  "-11.0 -5.0 136.5 142.5"
do
  set -- $region
  cargo run --release --features dem --bin erosion_bake -- \
    --cache assets/large_files/terrain/erosion --quality standard \
    --region "$1" "$2" "$3" "$4"
done
```

The tool takes the same DEM the runtime selects
(`resolved_earth_dem()`), so the shipped signature matches the default runtime
configuration. `catalog::tests::shipped_erosion_prebake_matches_the_runtime_signature`
fails if the pack and runtime signature drift apart.

## Coarse LODs consume the preprocessed base

Erosion is a tile-scale field: at `standard`, one sample is about 3.4 km. A
patch at LOD 9 or coarser spans many tiles and cannot represent them. Rendering
therefore uses the preprocessed measured base for patches at LOD 9 and below,
blends the eroded field in at LOD 10, and uses it fully from LOD 11. Collision,
radar altitude, and physics keep sampling `height_m` (the full eroded surface)
at every level through the `mesh_height_m` presentation contract.

The same policy covers the other coarse presentation paths:

- `prepare_mesh_sample` warms the erosion tile only when the mesh will sample
  it; whole-planet cover no longer builds one tile per patch.
- `mesh_lake_depth_m` returns zero below the full-detail LOD; a lake smaller
  than the patch cannot be seen, and querying it would rebuild the raster.
- Coarse surface maps already use overview height/moisture/slope and zero river
  strength (see the material overhaul), and the coarse albedo does the same.

Vegetation at LOD 8–10 still reads the authoritative gate signals so the
accepted tree set nests across LODs; at the shipped launch sites those reads hit
the prebaked pack. Elsewhere they are the remaining bounded runtime tile use.

## Not yet done

- Async tile loading / generation so a cache miss never blocks a worker; misses
  are currently simulated inline on the terrain worker.
- Prebaked patch surface maps (albedo, normal, layer weights, occlusion) for the
  launch views. The data is deterministic and cacheable, but a nine-site pack is
  on the order of 100+ MiB, so it needs a measured size/quality decision first.
- Serving a preprocessed global overview to coarse LODs is now done through the
  base-height policy above rather than through a separate global raster.
