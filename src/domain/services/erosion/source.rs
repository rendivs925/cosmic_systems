//! The cached, deterministic `ErodedTerrainSource`: bakes erosion tiles on
//! demand and implements the shared `TerrainSource` contract.

use super::simulate::{canonical_lat_lon, sample_channel};
use super::{erode_tile, BaseProbe, ErosionConfig, ErosionTileStore, HeightRaster};
use crate::domain::services::cube_sphere::{PatchGeometricError, TerrainPatch};
use crate::domain::services::terrain_source::{ElevationBounds, SurfaceClass, TerrainSource};
use std::cell::RefCell;
use std::collections::HashMap;
use std::error::Error;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

/// Distinguishes sources that may reuse the same thread-local cache slot.
/// The value only tags a cache entry; it never enters terrain output, noise,
/// erosion or physics, so assigning it at construction cannot change results.
static NEXT_EROSION_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

/// Most recent erosion tile on one worker thread: `(instance, tx, ty, tile)`.
type LastErosionTile = (u64, i64, i64, Arc<HeightRaster>);

thread_local! {
    /// Most recent erosion tile on this worker thread: `(instance, tx, ty, tile)`.
    ///
    /// A 128² surface map samples one 2° tile tens of thousands of times. The
    /// authoritative LRU is behind a mutex so all workers can share eviction,
    /// which turned that per-sample lookup into a contended lock on the terrain
    /// generation path. This slot is a pure read-through cache: a miss falls
    /// back to the mutex-backed cache and revalidates nothing, because erosion
    /// rasters are immutable and deterministic per instance. It holds one
    /// `Arc`, so it cannot leak more than one tile per thread.
    static LAST_EROSION_TILE: RefCell<Option<LastErosionTile>> =
        const { RefCell::new(None) };
}

/// Failure installing an offline-baked erosion tile into the runtime cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErosionTileError {
    /// The payload is malformed or inconsistent with the configured tile grid.
    InvalidTile(String),
}

impl fmt::Display for ErosionTileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTile(message) => {
                write!(formatter, "invalid baked erosion tile: {message}")
            }
        }
    }
}

impl Error for ErosionTileError {}

pub(super) fn sample(raster: &HeightRaster, lat: f64, lon: f64) -> (f64, f64) {
    sample_channel(raster, &raster.data, lat, lon)
}

/// Lowest rendered LOD that uses the eroded field. A `standard` erosion tile
/// samples about every 3.4 km, so a patch at this level already spans several
/// tiles and cannot resolve them; the preprocessed base is the honest surface
/// there. Collision keeps the full eroded `height_m` at every level.
const EROSION_MESH_FADE_FIRST_LEVEL: u32 = 9;
/// LOD at which the eroded field is fully present. Between the first level and
/// this one the rendered mesh blends to the base, so refining into the near
/// field never pops.
const EROSION_MESH_FADE_FULL_LEVEL: u32 = 11;

/// How much eroded relief a rendered patch at `patch_level` should carry.
/// Coarse cover uses the preprocessed base alone; this is what stops a planet-
/// wide LOD traversal from simulating thousands of erosion tiles.
fn erosion_mesh_weight(patch_level: u32) -> f64 {
    if patch_level >= EROSION_MESH_FADE_FULL_LEVEL {
        1.0
    } else if patch_level <= EROSION_MESH_FADE_FIRST_LEVEL {
        0.0
    } else {
        let t = (patch_level - EROSION_MESH_FADE_FIRST_LEVEL) as f64
            / (EROSION_MESH_FADE_FULL_LEVEL - EROSION_MESH_FADE_FIRST_LEVEL) as f64;
        t * t * (3.0 - 2.0 * t)
    }
}

/// Return how much of an erosion raster contributes at an edge-factor value.
/// `sample` reports 0 at tile center and 1 at the boundary. The configured
/// feather is measured as a fraction of the full tile width, so the simulated
/// terrain occupies the interior and only blends to the analytic source near
/// the actual tile edge.
pub(super) fn erosion_weight(edge_factor: f64, edge_feather: f64) -> f64 {
    let distance_from_edge = (1.0 - edge_factor.clamp(0.0, 1.0)) * 0.5;
    let t = (distance_from_edge / edge_feather.max(f64::EPSILON)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// analytic source near tile boundaries so independent tiles stay continuous.
#[derive(Debug)]
pub struct ErodedTerrainSource {
    /// Surface the erosion wrapper samples for per-point queries (payload
    /// overlay, sea datum, classification). It may change residency while the
    /// app runs.
    pub(super) base: Arc<dyn TerrainSource>,
    /// Base the rasters are *baked* from. It must be immutable for the life of
    /// the source: streamed measured payloads are a sampling overlay, not a
    /// bake input. Baking from a source whose residency changes would make the
    /// eroded field (and its moisture/flow channels) depend on load order.
    bake_base: Arc<dyn TerrainSource>,
    cfg: ErosionConfig,
    pub(super) cache: Mutex<TileCache>,
    in_flight: Mutex<HashMap<(i64, i64), Arc<TileBuild>>>,
    /// Optional persistent preprocessed tiles. A hit short-circuits the bake;
    /// a miss falls back to the authoritative runtime bake and, when writable,
    /// records the result for later runs.
    store: Option<Arc<ErosionTileStore>>,
    /// Cache tag for the per-thread last-tile slot. Not terrain input.
    instance_id: u64,
}

/// One lock keeps LRU metadata and resident tiles coherent. Recency is tracked
/// with an O(1) logical timestamp per tile rather than a reordered list, so the
/// hot `get` path never scans the whole cache; the only O(n) step is finding
/// the least-recently-used tile when an insert must evict.
///
/// Resident tiles are **not** revalidated against the base on a hit. A
/// `TerrainSource` is immutable for the life of the source (the measured DEM is
/// "entirely resident, immutable"; no source mutates its elevation in place), so
/// a tile keyed by `(tx, ty)` always maps to the same deterministic bake for the
/// base this source holds. Cross-`TerrainSource`/cross-run staleness is the disk
/// store's concern, guarded there by the recorded base probe.
#[derive(Debug)]
pub(super) struct TileCache {
    pub(super) tiles: HashMap<(i64, i64), Arc<HeightRaster>>,
    last_used: HashMap<(i64, i64), u64>,
    clock: u64,
}

impl TileCache {
    pub(super) fn with_capacity(capacity: usize) -> Self {
        Self {
            tiles: HashMap::with_capacity(capacity),
            last_used: HashMap::with_capacity(capacity),
            clock: 0,
        }
    }

    fn get(&mut self, key: (i64, i64)) -> Option<Arc<HeightRaster>> {
        let tile = self.tiles.get(&key).cloned();
        if tile.is_some() {
            self.touch(key);
        }
        tile
    }

    fn insert(&mut self, key: (i64, i64), tile: Arc<HeightRaster>, capacity: usize) {
        if !self.tiles.contains_key(&key) {
            while self.tiles.len() >= capacity {
                let Some((&victim, _)) = self.last_used.iter().min_by_key(|(_, used)| **used)
                else {
                    break;
                };
                self.tiles.remove(&victim);
                self.last_used.remove(&victim);
            }
        }
        self.tiles.insert(key, tile);
        self.touch(key);
    }

    fn touch(&mut self, key: (i64, i64)) {
        self.clock = self.clock.wrapping_add(1);
        self.last_used.insert(key, self.clock);
    }
}

/// Shared completion state for one tile bake. It prevents concurrent geometry
/// jobs from simulating identical terrain while allowing distinct tiles to bake
/// independently.
#[derive(Debug, Default)]
struct TileBuild {
    tile: Mutex<Option<Arc<HeightRaster>>>,
    completed: Condvar,
}

impl ErodedTerrainSource {
    pub fn new(base: Arc<dyn TerrainSource>, cfg: ErosionConfig) -> Self {
        Self::with_store(base, cfg, None)
    }

    /// Construct with an optional preprocessed tile store. The store is keyed by
    /// the bake identity the caller encoded into it; tiles whose base probe no
    /// longer matches the live base are ignored and re-baked.
    pub fn with_store(
        base: Arc<dyn TerrainSource>,
        cfg: ErosionConfig,
        store: Option<Arc<ErosionTileStore>>,
    ) -> Self {
        Self::with_store_over_bake_base(Arc::clone(&base), base, cfg, store)
    }

    /// Construct with a distinct, immutable bake base.
    ///
    /// `base` answers per-point queries and may include a streamed measured
    /// payload overlay; `bake_base` is the coarse surface the erosion rasters
    /// are simulated from. Callers must pass a `bake_base` whose value cannot
    /// change during the run, or the field would depend on which payload tiles
    /// happened to be resident when a tile was first sampled.
    pub fn with_store_over_bake_base(
        base: Arc<dyn TerrainSource>,
        bake_base: Arc<dyn TerrainSource>,
        cfg: ErosionConfig,
        store: Option<Arc<ErosionTileStore>>,
    ) -> Self {
        cfg.validate();
        let cache_capacity = cfg.cache_max_tiles;
        Self {
            base,
            bake_base,
            cfg,
            // Raster buffers are retained by the bounded cache, so reserve all
            // metadata storage before the first terrain task reaches it.
            cache: Mutex::new(TileCache::with_capacity(cache_capacity)),
            in_flight: Mutex::new(HashMap::with_capacity(cache_capacity.min(8))),
            store,
            instance_id: NEXT_EROSION_INSTANCE_ID.fetch_add(1, Ordering::Relaxed),
        }
    }

    /// Sample the pre-erosion bake base across a tile on the store's probe
    /// grid. Stored with every baked tile so a cache hit is rejected when the
    /// bake base changes.
    fn base_probe(&self, lat_min: f64, lat_max: f64, lon_min: f64, lon_max: f64) -> BaseProbe {
        BaseProbe::sample(self.bake_base.as_ref(), lat_min, lat_max, lon_min, lon_max)
    }

    /// Install an offline-baked erosion tile. The tile is keyed by its
    /// geographic bounds on the configured tile grid, so every subsequent
    /// sample of that tile reads the baked height/flow/moisture channels and
    /// never runs the runtime bake. Tiles without a baked payload keep baking
    /// on demand; both paths are bit-identical because `erode_tile` is a pure
    /// deterministic function of the base source, configuration, and tile seed.
    pub fn install_baked_tile(&self, tile: HeightRaster) -> Result<(), ErosionTileError> {
        let expected = (tile.width as usize)
            .checked_mul(tile.height as usize)
            .ok_or_else(|| ErosionTileError::InvalidTile("tile dimensions overflow".into()))?;
        if tile.width < 2
            || tile.height < 2
            || tile.data.len() != expected
            || tile.flow.len() != expected
            || tile.moisture.len() != expected
            || tile.water_surface.len() != expected
        {
            return Err(ErosionTileError::InvalidTile(
                "tile channels are inconsistent with its dimensions".into(),
            ));
        }
        let span_lat = (tile.lat_max - tile.lat_min).abs();
        let span_lon = (tile.lon_max - tile.lon_min).abs();
        if !span_lat.is_finite()
            || !span_lon.is_finite()
            || (span_lat - self.cfg.tile_deg).abs() > 1e-9
            || (span_lon - self.cfg.tile_deg).abs() > 1e-9
        {
            return Err(ErosionTileError::InvalidTile(
                "tile bounds do not match the configured tile size".into(),
            ));
        }
        if tile
            .data
            .iter()
            .chain(tile.flow.iter())
            .chain(tile.moisture.iter())
            .chain(tile.water_surface.iter())
            .any(|value| !value.is_finite())
        {
            return Err(ErosionTileError::InvalidTile(
                "tile channels must be finite".into(),
            ));
        }
        if tile
            .moisture
            .iter()
            .any(|value| !(0.0..=1.0).contains(value))
        {
            return Err(ErosionTileError::InvalidTile(
                "tile moisture must be normalized to [0, 1]".into(),
            ));
        }
        let key = Self::tile_key(
            tile.lat_min + (tile.lat_max - tile.lat_min) * 0.5,
            tile.lon_min + (tile.lon_max - tile.lon_min) * 0.5,
            self.cfg.tile_deg,
        );
        self.cache.lock().expect("erosion cache lock").insert(
            key,
            Arc::new(tile),
            self.cfg.cache_max_tiles,
        );
        Ok(())
    }

    /// Number of erosion tiles currently resident in the bounded LRU cache.
    pub fn resident_tile_count(&self) -> usize {
        self.cache.lock().expect("erosion cache lock").tiles.len()
    }

    /// Produce the exact runtime erosion raster for the tile containing a
    /// coordinate. This is the payload an offline bake writes and later
    /// installs with [`Self::install_baked_tile`]; because it reuses
    /// `erode_tile` with the same tile seed, the baked and runtime paths are
    /// identical.
    pub fn bake_tile_containing(&self, latitude_deg: f64, longitude_deg: f64) -> HeightRaster {
        let (latitude_deg, longitude_deg) = canonical_lat_lon(latitude_deg, longitude_deg);
        let tile_deg = self.cfg.tile_deg;
        let (tx, ty) = Self::tile_key(latitude_deg, longitude_deg, tile_deg);
        let lat_min = ty as f64 * tile_deg;
        let lat_max = lat_min + tile_deg;
        let lon_min = tx as f64 * tile_deg;
        let lon_max = lon_min + tile_deg;
        erode_tile(
            self.bake_base.as_ref(),
            lat_min,
            lat_max,
            lon_min,
            lon_max,
            &self.cfg,
            self.tile_seed(tx, ty),
        )
    }

    pub(super) fn tile_key(lat: f64, lon: f64, tile_deg: f64) -> (i64, i64) {
        let (lat, lon) = canonical_lat_lon(lat, lon);
        let tx = (lon / tile_deg).floor() as i64;
        let ty = (lat / tile_deg).floor() as i64;
        (tx, ty)
    }

    fn tile_seed(&self, tx: i64, ty: i64) -> u64 {
        let mix = (tx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ (ty as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
        self.cfg.seed ^ mix
    }

    /// Read the tile covering `(lat, lon)`, reusing this worker thread's last
    /// tile when possible. The shared LRU is mutex-protected; a per-thread
    /// read-through slot keeps the hot sampling path off that lock. Misses fall
    /// back to the authoritative cache/bake and are equivalent by construction.
    fn get_tile(&self, lat: f64, lon: f64) -> Arc<HeightRaster> {
        let (lat, lon) = canonical_lat_lon(lat, lon);
        let (tx, ty) = Self::tile_key(lat, lon, self.cfg.tile_deg);
        if let Some(tile) = self.last_thread_tile(tx, ty) {
            return tile;
        }
        let tile = self.load_tile(tx, ty);
        LAST_EROSION_TILE.with(|slot| {
            *slot.borrow_mut() = Some((self.instance_id, tx, ty, Arc::clone(&tile)));
        });
        tile
    }

    fn last_thread_tile(&self, tx: i64, ty: i64) -> Option<Arc<HeightRaster>> {
        LAST_EROSION_TILE.with(|slot| {
            slot.borrow()
                .as_ref()
                .filter(|(instance, x, y, _)| *instance == self.instance_id && *x == tx && *y == ty)
                .map(|(_, _, _, tile)| Arc::clone(tile))
        })
    }

    fn load_tile(&self, tx: i64, ty: i64) -> Arc<HeightRaster> {
        let tile_deg = self.cfg.tile_deg;

        // Check cache first.
        {
            let mut cache = self.cache.lock().expect("erosion cache lock");
            if let Some(tile) = cache.get((tx, ty)) {
                return tile;
            }
        }

        let (build, generates_tile) = {
            let mut in_flight = self.in_flight.lock().expect("erosion in-flight lock");
            match in_flight.get(&(tx, ty)) {
                Some(build) => (Arc::clone(build), false),
                None => {
                    let build = Arc::new(TileBuild::default());
                    in_flight.insert((tx, ty), Arc::clone(&build));
                    (build, true)
                }
            }
        };

        if !generates_tile {
            let mut tile = build.tile.lock().expect("erosion tile build lock");
            while tile.is_none() {
                tile = build.completed.wait(tile).expect("erosion tile build wait");
            }
            return Arc::clone(tile.as_ref().expect("completed erosion tile"));
        }

        // Generate (deterministic per tile) without holding the cache lock so
        // independent tiles continue to generate in parallel.
        let lat_min = ty as f64 * tile_deg;
        let lat_max = lat_min + tile_deg;
        let lon_min = tx as f64 * tile_deg;
        let lon_max = lon_min + tile_deg;

        // Preprocessed tiles short-circuit the runtime bake. A stored tile is
        // trusted only when its recorded base probe still matches the live base,
        // so a changed DEM or a newly resident elevation payload re-bakes.
        if let Some(store) = &self.store {
            if let Some((stored, stored_probe)) = store.load(tx, ty, self.cfg.resolution, tile_deg)
            {
                let live_probe = self.base_probe(lat_min, lat_max, lon_min, lon_max);
                if stored_probe.matches(live_probe) {
                    let tile = Arc::new(stored);
                    self.cache.lock().expect("erosion cache lock").insert(
                        (tx, ty),
                        Arc::clone(&tile),
                        self.cfg.cache_max_tiles,
                    );
                    let mut completed_tile = build.tile.lock().expect("erosion tile build lock");
                    *completed_tile = Some(Arc::clone(&tile));
                    build.completed.notify_all();
                    self.in_flight
                        .lock()
                        .expect("erosion in-flight lock")
                        .remove(&(tx, ty));
                    return tile;
                }
            }
        }

        let tile = Arc::new(erode_tile(
            self.bake_base.as_ref(),
            lat_min,
            lat_max,
            lon_min,
            lon_max,
            &self.cfg,
            self.tile_seed(tx, ty),
        ));

        // Record the freshly baked tile for later runs. A write failure is not
        // fatal: the runtime bake remains authoritative for this session.
        if let Some(store) = &self.store {
            let probe = self.base_probe(lat_min, lat_max, lon_min, lon_max);
            let _ = store.save(tx, ty, tile.as_ref(), probe);
        }

        self.cache.lock().expect("erosion cache lock").insert(
            (tx, ty),
            Arc::clone(&tile),
            self.cfg.cache_max_tiles,
        );

        {
            let mut completed_tile = build.tile.lock().expect("erosion tile build lock");
            *completed_tile = Some(Arc::clone(&tile));
            build.completed.notify_all();
        }
        self.in_flight
            .lock()
            .expect("erosion in-flight lock")
            .remove(&(tx, ty));
        tile
    }
}

impl TerrainSource for ErodedTerrainSource {
    fn height_m(&self, latitude_deg: f64, longitude_deg: f64) -> f64 {
        let (latitude_deg, longitude_deg) = canonical_lat_lon(latitude_deg, longitude_deg);
        // A resident regional payload is measured data at a finer resolution
        // than this erosion field, which refines the coarse global base. Never
        // let the refinement overwrite the measurement: on a coastal site the
        // global fallback can sit several metres below the payload, and the
        // erosion tile is baked before most payload tiles are resident.
        if let Some(measured) = self
            .base
            .resident_measured_height_m(latitude_deg, longitude_deg)
        {
            return measured;
        }
        let tile = self.get_tile(latitude_deg, longitude_deg);
        let (eroded, edge) = sample(&tile, latitude_deg, longitude_deg);
        let weight = erosion_weight(edge, self.cfg.edge_feather);
        if weight == 1.0 {
            eroded
        } else {
            // Feather back to the field this raster was baked from, never to a
            // different streamed overlay.
            let base_h = self.bake_base.height_m(latitude_deg, longitude_deg);
            base_h + (eroded - base_h) * weight
        }
    }

    fn elevation_bounds_m(&self) -> ElevationBounds {
        // The eroded field stays within the source's declared envelope: thermal
        // and hydraulic transport conserve material and river carving only
        // lowers channels, so the base bounds remain a conservative interval.
        self.base.elevation_bounds_m()
    }

    fn patch_geometric_error(&self, patch: &TerrainPatch) -> PatchGeometricError {
        // Delegate so the base source's tighter per-patch metadata survives the
        // erosion wrapper; deriving error from global bounds here would force
        // needless LOD subdivision.
        self.base.patch_geometric_error(patch)
    }

    fn mesh_height_m(&self, latitude_deg: f64, longitude_deg: f64, patch_level: u32) -> f64 {
        let (latitude_deg, longitude_deg) = canonical_lat_lon(latitude_deg, longitude_deg);
        // A resident measured payload outranks the erosion field at every LOD,
        // exactly as in `height_m`. Returning it directly also avoids building a
        // tile only to discard the result.
        if let Some(measured) = self
            .base
            .resident_measured_height_m(latitude_deg, longitude_deg)
        {
            return measured;
        }
        let base_m = self
            .bake_base
            .mesh_height_m(latitude_deg, longitude_deg, patch_level);
        let weight = erosion_mesh_weight(patch_level);
        if weight <= 0.0 {
            // Coarse planetary cover consumes the preprocessed base only. The
            // erosion raster cannot be represented at this patch size, and
            // sampling it would simulate a tile for every face-sized node.
            return base_m;
        }
        let eroded = self.height_m(latitude_deg, longitude_deg);
        if weight >= 1.0 {
            eroded
        } else {
            // Smooth handoff into the near field. Mesh-only: collision keeps the
            // full eroded surface through `height_m`.
            base_m + (eroded - base_m) * weight
        }
    }

    fn surface_class(&self, latitude_deg: f64, longitude_deg: f64) -> SurfaceClass {
        self.base.surface_class(latitude_deg, longitude_deg)
    }

    fn sea_level_height_m(&self, latitude_deg: f64, longitude_deg: f64) -> f64 {
        self.base.sea_level_height_m(latitude_deg, longitude_deg)
    }

    fn radial_datum_offset_m(&self, latitude_deg: f64, longitude_deg: f64) -> f64 {
        self.base.radial_datum_offset_m(latitude_deg, longitude_deg)
    }

    fn vegetation_density(&self, latitude_deg: f64, longitude_deg: f64) -> f64 {
        self.base.vegetation_density(latitude_deg, longitude_deg)
    }

    fn prepare_sample(&self, latitude_deg: f64, longitude_deg: f64) {
        let (latitude_deg, longitude_deg) = canonical_lat_lon(latitude_deg, longitude_deg);
        self.base.prepare_sample(latitude_deg, longitude_deg);
        self.get_tile(latitude_deg, longitude_deg);
    }

    fn prepare_mesh_sample(&self, latitude_deg: f64, longitude_deg: f64, patch_level: u32) {
        let (latitude_deg, longitude_deg) = canonical_lat_lon(latitude_deg, longitude_deg);
        // The base preparation can warm streamed measured payloads; keep it.
        // The erosion tile is only built when the mesh will sample it.
        self.base.prepare_sample(latitude_deg, longitude_deg);
        if erosion_mesh_weight(patch_level) > 0.0 {
            self.get_tile(latitude_deg, longitude_deg);
        }
    }

    fn mesh_lake_depth_m(&self, latitude_deg: f64, longitude_deg: f64, patch_level: u32) -> f64 {
        // Lake depth is derived from the erosion raster. Below the full-detail
        // level a lake is smaller than the patch can represent, so querying it
        // would rebuild the raster only to hide the result.
        if patch_level >= EROSION_MESH_FADE_FULL_LEVEL {
            self.lake_depth_m(latitude_deg, longitude_deg)
        } else {
            0.0
        }
    }

    fn moisture(&self, latitude_deg: f64, longitude_deg: f64) -> f64 {
        let (latitude_deg, longitude_deg) = canonical_lat_lon(latitude_deg, longitude_deg);
        let tile = self.get_tile(latitude_deg, longitude_deg);
        let (eroded, edge_factor) =
            sample_channel(&tile, &tile.moisture, latitude_deg, longitude_deg);
        let eroded = eroded.clamp(0.0, 1.0);
        let weight = erosion_weight(edge_factor, self.cfg.edge_feather);
        if weight == 1.0 {
            eroded
        } else {
            let base = self.bake_base.moisture(latitude_deg, longitude_deg);
            base + (eroded - base) * weight
        }
    }

    fn river_strength(&self, latitude_deg: f64, longitude_deg: f64) -> f64 {
        let (latitude_deg, longitude_deg) = canonical_lat_lon(latitude_deg, longitude_deg);
        let tile = self.get_tile(latitude_deg, longitude_deg);
        let (flow, edge) = sample_channel(&tile, &tile.flow, latitude_deg, longitude_deg);
        // A channel begins at the configured carving threshold and reaches full
        // visual strength at three times that flow, matching the carve cap.
        let normalized = (flow / f64::from(self.cfg.river_flow_threshold.max(f32::MIN_POSITIVE)))
            .log2()
            / 3.0f64.log2();
        let eroded = normalized.clamp(0.0, 1.0);
        let weight = erosion_weight(edge, self.cfg.edge_feather);
        let base = self.bake_base.river_strength(latitude_deg, longitude_deg);
        base + (eroded - base) * weight
    }

    fn flow(&self, latitude_deg: f64, longitude_deg: f64) -> f64 {
        let (latitude_deg, longitude_deg) = canonical_lat_lon(latitude_deg, longitude_deg);
        let tile = self.get_tile(latitude_deg, longitude_deg);
        let (flow, edge) = sample_channel(&tile, &tile.flow, latitude_deg, longitude_deg);
        // Linear against the same full-scale reference as `river_strength`
        // (three times the carving threshold), so `flow` is nonzero in the
        // drainage below the channel threshold and saturates where a river is
        // carved. This is a presentation signal for alluvial/riparian material;
        // it is never read by collision or physics.
        let reference = f64::from(self.cfg.river_flow_threshold.max(f32::MIN_POSITIVE)) * 3.0;
        let eroded = (flow / reference).clamp(0.0, 1.0);
        let weight = erosion_weight(edge, self.cfg.edge_feather);
        let base = self.bake_base.flow(latitude_deg, longitude_deg);
        base + (eroded - base) * weight
    }

    fn lake_depth_m(&self, latitude_deg: f64, longitude_deg: f64) -> f64 {
        let (latitude_deg, longitude_deg) = canonical_lat_lon(latitude_deg, longitude_deg);
        let tile = self.get_tile(latitude_deg, longitude_deg);
        let (surface, edge) =
            sample_channel(&tile, &tile.water_surface, latitude_deg, longitude_deg);
        let (height, _) = sample(&tile, latitude_deg, longitude_deg);
        let depth = (surface - height).max(0.0);
        // Feather the depth to zero at tile edges so adjacent independently
        // baked tiles cannot show a lake-depth step at their shared boundary.
        let weight = erosion_weight(edge, self.cfg.edge_feather);
        depth * weight
    }

    fn overview_height_m(&self, latitude_deg: f64, longitude_deg: f64) -> f64 {
        let (latitude_deg, longitude_deg) = canonical_lat_lon(latitude_deg, longitude_deg);
        self.base.overview_height_m(latitude_deg, longitude_deg)
    }

    fn overview_moisture(&self, latitude_deg: f64, longitude_deg: f64) -> f64 {
        let (latitude_deg, longitude_deg) = canonical_lat_lon(latitude_deg, longitude_deg);
        self.base.overview_moisture(latitude_deg, longitude_deg)
    }

    fn overview_slope_deg(&self, latitude_deg: f64, longitude_deg: f64) -> f64 {
        let (latitude_deg, longitude_deg) = canonical_lat_lon(latitude_deg, longitude_deg);
        self.base.overview_slope_deg(latitude_deg, longitude_deg)
    }

    fn zone_lat(&self, latitude_deg: f64) -> f64 {
        self.base.zone_lat(canonical_lat_lon(latitude_deg, 0.0).0)
    }
}
