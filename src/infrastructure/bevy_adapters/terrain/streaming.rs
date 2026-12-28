//! Cube-sphere terrain streaming (AGENTS.md sections 22-23).
//!
//! A `TerrainPatchManager` resource is driven each tick by a streaming system
//! that keeps a complete coarse cube-sphere cover with viewport-wide refinement through the
//! requested → generating → ready → visible → cached → evicted lifecycle, and
//! enforces the configured memory budget by evicting least-recently-used cached
//! patches. Generated patch geometry is built deterministically from the shared
//! per-planet `TerrainSource`. Coarse roots provide fallback coverage for the
//! active viewport; only its visible terrain is refined.
//!
//! Visibility/LOD selection lives in [`selection`]; the telemetry snapshot lives
//! in [`metrics`].

use crate::domain::services::cube_sphere::{
    build_patch_geometry_with_cutouts, direction_to_lat_lon, face_uv_to_direction,
    patch_world_size_m, select_quadtree_leaves, visible_leaves_for_cover, CameraProjection,
    PatchEdge, PatchGeometry, QuadtreePatchState, QuadtreeSelectionConfig, TerrainMeshCutout,
    TerrainPatch,
};
use crate::domain::services::elevation_pyramid::{
    ElevationPyramidError, ElevationTile, TileElevationSource,
};
use crate::domain::services::land_cover::{LandCoverPackage, LandCoverSet};
use crate::domain::services::reference_frames::{
    body_fixed_to_planet_inertial_rotation, planet_inertial_to_body_fixed,
};
use crate::domain::services::shipped_paths;
use crate::domain::services::soil::{SoilPackage, SoilSet, DEFAULT_SOIL_DIR};
use crate::domain::services::surface_fields::{
    SurfaceFieldsPackage, SurfaceFieldsSet, DEFAULT_SURFACE_FIELDS_DIR,
};
use crate::domain::services::terrain_patch_manager::{PatchState, TerrainPatchManager};
use crate::domain::services::terrain_source::{ElevationBounds, TerrainSource};
use crate::domain::services::vegetation::VegetationConfig;
use crate::domain::services::volumetric_geology::{
    build_rock_shell, RockShell, VolumetricGeologyConfig,
};
use crate::infrastructure::bevy_adapters::entity_components::*;
use crate::infrastructure::bevy_adapters::ephemeris::EphemerisSnapshot;
use crate::infrastructure::bevy_adapters::performance_components::PerformanceMetricsConfig;
use crate::infrastructure::bevy_adapters::rocket::components::{
    PrimaryVehicle, RocketMissionState, RocketPhysicsState, RocketPlanetBinding,
};
use crate::infrastructure::bevy_adapters::terrain::cutouts::TerrainMeshCutouts;
use crate::infrastructure::bevy_adapters::terrain::imagery::{
    ImageryMetrics, TerrainImageryResource,
};
use crate::infrastructure::bevy_adapters::terrain::performance::TerrainPerformanceTelemetry;
use crate::infrastructure::bevy_adapters::terrain::render::{
    RenderOrigin, TerrainPatchCached, TerrainPatchEvicted, TerrainPatchReady, TerrainRenderConfig,
    VolumetricGeologySettings,
};
use crate::infrastructure::bevy_adapters::terrain::surface::{
    max_river_mesh_bytes, prepare_patch_surface, supports_coarse_albedo, supports_local_surfaces,
    PreparedPatchSurface, COARSE_ALBEDO_MAP_BYTES, LOCAL_SURFACE_MAP_BYTES,
    MAX_COARSE_VEGETATION_MESH_BYTES, MAX_IMPOSTOR_VEGETATION_MESH_BYTES,
    MAX_VEGETATION_MESH_BYTES, VEGETATION_GROUND_COVER_MIN_PATCH_LEVEL,
    VEGETATION_IMPOSTOR_MIN_PATCH_LEVEL, VEGETATION_MIN_PATCH_LEVEL,
};
use bevy::tasks::{block_on, futures_lite::future, AsyncComputeTaskPool, Task};
use bevy::{math::DVec3, prelude::*};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Instant;

mod metrics;
mod selection;

use self::metrics::*;
use self::selection::*;

/// Camera/LOD constants.
/// The initial hierarchy keeps global roots inexpensive while allowing local
/// detail down to roughly 2.4 km patches at Earth scale. Higher-resolution DEM
/// and imagery work can raise this only after profiling the visible leaf budget.
const MAX_PATCH_LEVEL: u32 = 14;
const FOV_RAD: f64 = 1.0;
const SCREEN_HEIGHT_PX: f64 = 1080.0;
#[cfg(target_os = "android")]
const SCREEN_ERROR_PX: f64 = 5.0;
#[cfg(not(target_os = "android"))]
const SCREEN_ERROR_PX: f64 = 4.0;
/// Domain geometry retains f64 position/normal and two UV sets. The renderer
/// creates a second f32 mesh with position, normal, two UVs, and vertex color,
/// so budget both copies.
const DOMAIN_BYTES_PER_VERTEX: u64 = 64;
const RENDER_BYTES_PER_VERTEX: u64 = 56;
const BYTES_PER_INDEX: u64 = 4;
/// Streaming byte budget for resident terrain geometry.
/// Android: 80MB to prevent OOM on low-end devices
/// Desktop: 160MB for high-detail terrain
#[cfg(target_os = "android")]
const DEFAULT_BUDGET_BYTES: u64 = 80 * 1024 * 1024;
#[cfg(not(target_os = "android"))]
const DEFAULT_BUDGET_BYTES: u64 = 160 * 1024 * 1024;
const METRICS_GENERATED_TILE_INTERVAL: usize = 32;
/// Elevation payload decoding is strictly lower priority than geometry
/// publication. Admit at most this many tile decodes per reconciliation so a
/// cold geometry viewport never loses worker capacity to payload work.
const MAX_ELEVATION_TILES_PER_FRAME: usize = 4;
/// Body-fixed look-ahead used to prefetch payload tiles toward the vehicle's
/// flight path. Geometry publication keeps priority, so this only spends
/// otherwise idle decode capacity.
const ELEVATION_PREFETCH_LEAD_S: f64 = 30.0;
/// Minimum distance for LOD calculation when on the ground.
/// Uses estimated camera-to-terrain distance (~150m) instead of orbital heuristic.
const SURFACE_LOD_DISTANCE_M: f64 = 150.0;
/// Altitude threshold below which surface LOD distance is used.
const SURFACE_LOD_ALTITUDE_THRESHOLD_M: f64 = 10_000.0;
/// Extra frustum angle retained around the viewport so terrain does not pop at
/// its edge while the camera is moving between streaming updates.
const VIEWPORT_PREFETCH_MARGIN_RAD: f64 = 0.2;
/// Cap on CPU terrain bakes admitted per presentation frame. The effective
/// limit is still the number of idle worker threads (`generation_capacity`), so
/// a larger cap lets a cold viewport fill the reserved pool quickly instead of
/// admitting two tiles at a time and leaving most of the screen coarse for
/// seconds. Submission itself is cheap and cancellable.
const MAX_TERRAIN_TASKS_PER_FRAME: usize = 8;
/// Bound active coverage, including its protected progressive fallback chain,
/// to the 128 MiB cache budget. Raising it without more per-frame capacity only
/// moves the bottleneck to generation/upload and raises reconcile cost, so keep
/// it matched to the budget.
const MAX_VIEWPORT_TARGET_LEAVES: usize = 300;
/// Bound projected-error sampling independently of the final balanced cover.
/// The domain selector separately charges the exact neighbor-balance closure.
const MAX_VIEWPORT_UNBALANCED_LEAVES: usize = MAX_VIEWPORT_TARGET_LEAVES - 64;
/// Full quadtree reconciliation is bounded to this rate while async job polling
/// remains per-frame. Camera movement beyond the thresholds below bypasses it.
const STREAM_RECONCILE_INTERVAL_S: f64 = 1.0 / 30.0;
const FOCUS_RECONCILE_ANGLE_RAD: f64 = 0.01;
const VIEWPORT_POSITION_RECONCILE_RATIO: f64 = 0.01;
#[cfg(target_os = "android")]
const LOD_HYSTERESIS_RATIO: f64 = 0.3;
#[cfg(not(target_os = "android"))]
const LOD_HYSTERESIS_RATIO: f64 = 0.2;
/// Smooth `[0,1]` ramp used to blend the on-ground and orbital LOD distances so
/// the terrain LOD level steps gradually rather than jumping several at once.
fn smoothstep(a: f64, b: f64, x: f64) -> f64 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Bevy resource wrapping the domain streaming manager plus the generated
/// patch geometry cache.
#[derive(Resource)]
pub struct TerrainStreamingResource {
    pub manager: TerrainPatchManager,
    pub budget_bytes: u64,
    pub generated: HashMap<TerrainPatch, CachedTerrainGeometry>,
    /// Background geometry jobs for requested tiles. Every LOD, including roots,
    /// samples the authoritative source off the render thread.
    inflight: BTreeMap<TerrainPatch, InflightTerrainPatch>,
    /// Leaves currently published to the renderer. Generated descendants remain
    /// cached until all siblings are ready, then replace their parent together.
    pub published: BTreeSet<TerrainPatch>,
    /// Previous desired cover used to hold per-node split/merge decisions
    /// inside the hysteresis band.
    target_leaves: BTreeSet<TerrainPatch>,
    /// Planet that owns every entry in this cache. Patch coordinates alone are
    /// not sufficient when a rocket changes its bound celestial body.
    active_planet: Option<Entity>,
    /// Shared handle to the active planet's elevation payload source. It is the
    /// same authority collision and rendering sample; streaming only installs
    /// decoded tiles into it and never owns a second copy.
    elevation_source: Option<Arc<TileElevationSource>>,
    /// Optional presentation-only measured land-cover packages. Later packages
    /// override overlapping regional coverage; this never feeds collision.
    land_cover: Option<Arc<LandCoverSet>>,
    /// Optional presentation-only measured soil-texture packages. Later
    /// packages override overlapping regional coverage; never feeds collision.
    soil: Option<Arc<SoilSet>>,
    /// Optional presentation-only measured water/canopy fields. Later packages
    /// override overlapping regional coverage; never feeds collision.
    surface_fields: Option<Arc<SurfaceFieldsSet>>,
    /// Payload tiles currently being decoded off the main thread.
    elevation_inflight: BTreeMap<TerrainPatch, InflightElevationTile>,
    /// Payload tiles requested but not yet admitted to a worker task.
    elevation_pending: BTreeSet<TerrainPatch>,
    /// Requested geometry patches that the active package covers.
    elevation_covered_patches: usize,
    /// Covered requested patches whose finest payload tile is already resident.
    elevation_resident_patches: usize,
    /// Next generated-tile count at which streaming metrics are reported.
    next_metrics_report_at: usize,
    cadence: TerrainStreamingCadence,
}

impl Default for TerrainStreamingResource {
    fn default() -> Self {
        Self {
            manager: TerrainPatchManager::new(),
            budget_bytes: DEFAULT_BUDGET_BYTES,
            generated: HashMap::new(),
            inflight: BTreeMap::new(),
            published: BTreeSet::new(),
            target_leaves: TerrainPatch::roots().into_iter().collect(),
            active_planet: None,
            elevation_source: None,
            land_cover: None,
            soil: None,
            surface_fields: None,
            elevation_inflight: BTreeMap::new(),
            elevation_pending: BTreeSet::new(),
            elevation_covered_patches: 0,
            elevation_resident_patches: 0,
            next_metrics_report_at: 0,
            cadence: TerrainStreamingCadence::default(),
        }
    }
}

impl TerrainStreamingResource {
    /// The planet that owns `generated` and `published` terrain patches.
    pub fn active_planet(&self) -> Option<Entity> {
        self.active_planet
    }

    fn begin_bake(&mut self, request: TerrainPatchBakeRequest, task_pool: &AsyncComputeTaskPool) {
        self.manager.begin_generation(&request.patch);
        self.inflight
            .insert(request.patch, request.spawn(task_pool));
    }

    fn collect_completed_generation(&mut self) -> TerrainGenerationBatch {
        let completed: Vec<_> = self
            .inflight
            .iter_mut()
            .filter_map(|(patch, inflight)| {
                block_on(future::poll_once(&mut inflight.task)).map(|generated| (*patch, generated))
            })
            .collect();
        let mut batch = TerrainGenerationBatch::default();
        for (patch, generated) in completed {
            self.inflight.remove(&patch);
            self.generated.insert(
                patch,
                CachedTerrainGeometry {
                    geometry: generated.geometry,
                    surface: Some(generated.surface),
                    stitch_mask: generated.stitch_mask,
                    volumetric: generated.volumetric,
                },
            );
            self.manager.mark_ready(&patch);
            batch.record(generated.generation_ms);
        }
        batch
    }

    fn cancel_unrequested(&mut self, requested: &BTreeSet<TerrainPatch>) -> TerrainCancellation {
        let stale_inflight: Vec<_> = self
            .inflight
            .keys()
            .copied()
            .filter(|patch| !requested.contains(patch))
            .collect();
        let mut cancellation = TerrainCancellation {
            inflight: stale_inflight.len(),
            ..default()
        };
        for patch in stale_inflight {
            self.inflight.remove(&patch);
            self.manager.cancel_pending(&patch);
        }

        let stale_requested: Vec<_> = self
            .manager
            .patch_states()
            .filter_map(|(patch, state)| {
                (state == PatchState::Requested && !requested.contains(&patch)).then_some(patch)
            })
            .collect();
        cancellation.requested = stale_requested.len();
        for patch in stale_requested {
            self.manager.cancel_pending(&patch);
        }
        cancellation
    }

    /// Adopt the active planet's elevation payload handle. This is the same
    /// source attached to `PlanetTerrain`, so decoded tiles become authoritative
    /// for collision and rendering without a second terrain pipeline.
    fn adopt_elevation_source(&mut self, source: Option<Arc<TileElevationSource>>) {
        let changed = match (&self.elevation_source, &source) {
            (Some(current), Some(next)) => !Arc::ptr_eq(current, next),
            (None, None) => false,
            _ => true,
        };
        if changed {
            self.clear_elevation_work();
            self.elevation_source = source;
        }
    }

    /// Set the optional presentation-only measured land-cover package used to
    /// refine vegetation placement. It never feeds collision or physics.
    pub fn set_land_cover(&mut self, land_cover: Option<Arc<LandCoverSet>>) {
        self.land_cover = land_cover;
    }

    /// Install presentation-only measured soil texture. It never affects
    /// geometry, collision, altitude, or flight physics.
    pub fn set_soil(&mut self, soil: Option<Arc<SoilSet>>) {
        self.soil = soil;
    }

    /// Install presentation-only measured water and canopy fields. They never
    /// affect geometry, collision, altitude, or flight physics.
    pub fn set_surface_fields(&mut self, surface_fields: Option<Arc<SurfaceFieldsSet>>) {
        self.surface_fields = surface_fields;
    }

    fn begin_elevation_load(
        &mut self,
        request: ElevationTileRequest,
        task_pool: &AsyncComputeTaskPool,
    ) {
        self.elevation_pending.remove(&request.patch);
        self.elevation_inflight
            .insert(request.patch, request.spawn(task_pool));
    }

    /// Poll finished decodes on the presentation thread and install them into
    /// the shared source. Installation is a bounded cache insert and never
    /// blocks a terrain query.
    fn collect_completed_elevation(&mut self) -> ElevationDecodeBatch {
        let completed: Vec<_> = self
            .elevation_inflight
            .iter_mut()
            .filter_map(|(patch, inflight)| {
                block_on(future::poll_once(&mut inflight.task)).map(|result| (*patch, result))
            })
            .collect();
        let mut batch = ElevationDecodeBatch::default();
        let source = self.elevation_source.clone();
        for (patch, result) in completed {
            self.elevation_inflight.remove(&patch);
            let Some(source) = source.as_ref() else {
                continue;
            };
            match result {
                Ok(tile) => {
                    source.install_tile(tile);
                    batch.installed += 1;
                }
                Err(_) => batch.failed += 1,
            }
        }
        batch
    }

    /// Drop decode work for tiles that are no longer requested. Dropping a
    /// Bevy task cancels it; pending entries are likewise released.
    fn cancel_unrequested_elevation(&mut self, requested: &BTreeSet<TerrainPatch>) -> usize {
        let stale: Vec<_> = self
            .elevation_inflight
            .keys()
            .copied()
            .filter(|patch| !requested.contains(patch))
            .collect();
        let cancelled = stale.len();
        for patch in stale {
            self.elevation_inflight.remove(&patch);
        }
        let before = self.elevation_pending.len();
        self.elevation_pending
            .retain(|patch| requested.contains(patch));
        cancelled + (before - self.elevation_pending.len())
    }

    fn clear_elevation_work(&mut self) {
        self.elevation_inflight.clear();
        self.elevation_pending.clear();
        self.elevation_covered_patches = 0;
        self.elevation_resident_patches = 0;
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Metrics intentionally capture the complete cadence-limited streaming snapshot."
    )]
    fn metrics(
        &mut self,
        requested: &BTreeSet<TerrainPatch>,
        target: &BTreeSet<TerrainPatch>,
        completed: TerrainGenerationBatch,
        cancellation: TerrainCancellation,
        evicted_tiles: usize,
        prelaunch: bool,
        focus_max_lod: u32,
        culling: TerrainCullingStats,
        main_thread_ms: f64,
        imagery: ImageryMetrics,
    ) -> Option<TerrainStreamingMetrics> {
        if !completed.is_reportable() || self.generated.len() < self.next_metrics_report_at {
            return None;
        }

        self.next_metrics_report_at = self.generated.len() + METRICS_GENERATED_TILE_INTERVAL;
        Some(TerrainStreamingMetrics::capture(
            self,
            requested,
            target,
            completed,
            cancellation,
            evicted_tiles,
            prelaunch,
            focus_max_lod,
            culling,
            main_thread_ms,
            imagery,
        ))
    }
}

/// Generated geometry is valid only for the LOD stitch pattern used to build
/// its index buffer. Reusing it with a different neighboring LOD would reopen
/// T-junction cracks along the changed edge.
pub struct CachedTerrainGeometry {
    pub geometry: PatchGeometry,
    pub(crate) surface: Option<PreparedPatchSurface>,
    /// Optional Module 3 rock shell (body-fixed planet-centred), present only
    /// when volumetric geology is enabled and the patch is steep enough.
    pub(crate) volumetric: Option<RockShell>,
    stitch_mask: u8,
}

impl CachedTerrainGeometry {
    /// Build a cache entry from geometry alone. Test-only: production entries
    /// are always produced off-thread with their prepared surface and stitch
    /// mask by `collect_completed_generation`.
    #[cfg(test)]
    pub(crate) fn from_geometry(geometry: PatchGeometry) -> Self {
        Self {
            geometry,
            surface: None,
            volumetric: None,
            stitch_mask: 0,
        }
    }
}

struct InflightTerrainPatch {
    task: Task<GeneratedTerrainPatch>,
    started_at: Instant,
}

struct TerrainPatchBakeRequest {
    patch: TerrainPatch,
    source: Arc<dyn TerrainSource>,
    radius_m: f64,
    resolution: u32,
    skirt_depth_m: f64,
    stitched_edges: Vec<PatchEdge>,
    land_cover: Option<Arc<LandCoverSet>>,
    soil: Option<Arc<SoilSet>>,
    surface_fields: Option<Arc<SurfaceFieldsSet>>,
    /// Present when volumetric geology applies to this patch.
    volumetric: Option<VolumetricBakeRequest>,
    /// Body-fixed caps whose terrain mesh a site structure draws instead.
    cutouts: Vec<TerrainMeshCutout>,
}

/// The bounded parameters for one Module 3 rock shell bake.
#[derive(Debug, Clone, Copy)]
struct VolumetricBakeRequest {
    config: VolumetricGeologyConfig,
    cell_m: f64,
    half_extent_m: f64,
    vertical_range_m: f64,
}

impl TerrainPatchBakeRequest {
    fn spawn(self, task_pool: &AsyncComputeTaskPool) -> InflightTerrainPatch {
        let patch = self.patch;
        let task = task_pool.spawn(async move {
            let generation_started = Instant::now();
            let (lat, lon) = direction_to_lat_lon(patch.center_direction());
            self.source.prepare_mesh_sample(lat, lon, patch.level);
            let geometry = build_streamed_patch_geometry(
                &patch,
                self.source.as_ref(),
                self.radius_m,
                self.resolution,
                self.skirt_depth_m,
                &self.stitched_edges,
                &self.cutouts,
            );
            let surface = prepare_patch_surface(
                self.source.as_ref(),
                &patch,
                &geometry,
                self.radius_m,
                self.land_cover.as_deref().map(|land_cover| {
                    land_cover as &dyn crate::domain::services::land_cover::LandCoverLookup
                }),
                self.soil
                    .as_deref()
                    .map(|soil| soil as &dyn crate::domain::services::soil::SoilLookup),
                self.surface_fields.as_deref().map(|fields| {
                    fields as &dyn crate::domain::services::surface_fields::SurfaceFieldsLookup
                }),
            );
            let volumetric = self.volumetric.and_then(|request| {
                build_rock_shell(
                    self.source.as_ref(),
                    patch.center_direction(),
                    self.radius_m,
                    request.half_extent_m,
                    request.vertical_range_m,
                    request.cell_m,
                    request.config,
                )
            });
            GeneratedTerrainPatch {
                geometry,
                surface,
                volumetric,
                stitch_mask: stitch_mask(&self.stitched_edges),
                generation_ms: generation_started.elapsed().as_secs_f64() * 1_000.0,
            }
        });
        InflightTerrainPatch {
            task,
            started_at: Instant::now(),
        }
    }
}

struct InflightElevationTile {
    task: Task<Result<ElevationTile, ElevationPyramidError>>,
}

/// One worker-task request to read and decode a payload tile. The path is
/// resolved on the main thread; the worker only performs bounded file I/O and
/// deterministic decoding, and installation happens back on the main thread.
struct ElevationTileRequest {
    patch: TerrainPatch,
    path: std::path::PathBuf,
}

impl ElevationTileRequest {
    fn spawn(self, task_pool: &AsyncComputeTaskPool) -> InflightElevationTile {
        let path = self.path;
        let task = task_pool.spawn(async move {
            let bytes = std::fs::read(path)?;
            ElevationTile::from_bytes(&bytes)
        });
        InflightElevationTile { task }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct ElevationDecodeBatch {
    installed: usize,
    failed: usize,
}

#[derive(Debug, Clone, Copy, Default)]
struct TerrainGenerationBatch {
    completed_tiles: usize,
    generation_ms: f64,
}

impl TerrainGenerationBatch {
    fn record(&mut self, generation_ms: f64) {
        self.completed_tiles += 1;
        self.generation_ms += generation_ms;
    }

    fn is_reportable(self) -> bool {
        self.completed_tiles > 0
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct TerrainCancellation {
    inflight: usize,
    requested: usize,
}

impl TerrainCancellation {
    fn total(self) -> usize {
        self.inflight + self.requested
    }
}

struct GeneratedTerrainPatch {
    geometry: PatchGeometry,
    surface: PreparedPatchSurface,
    volumetric: Option<RockShell>,
    stitch_mask: u8,
    generation_ms: f64,
}

/// Decide whether a patch gets a Module 3 rock shell, and with what bounds.
/// Returns `None` when volumetric geology is disabled, the patch is coarser than
/// the configured level, or the bounded sample count would exceed the cap.
fn volumetric_bake_for(
    patch: TerrainPatch,
    radius_m: f64,
    settings: &VolumetricGeologySettings,
) -> Option<VolumetricBakeRequest> {
    if !settings.enabled || patch.level < settings.min_level || settings.config.validate().is_err()
    {
        return None;
    }
    if !radius_m.is_finite()
        || radius_m <= 0.0
        || !settings.cell_m.is_finite()
        || settings.cell_m <= 0.0
        || !settings.footprint_m.is_finite()
        || settings.footprint_m <= 0.0
        || !settings.vertical_range_m.is_finite()
        || settings.vertical_range_m <= 0.0
    {
        return None;
    }
    let world_size = patch_world_size_m(patch.level, radius_m);
    if !world_size.is_finite() || world_size <= 0.0 {
        return None;
    }
    // The shell is a bounded neighbourhood, not the whole patch: clamp the
    // configured footprint to the patch so it never crosses into a neighbour,
    // and never let the half-extent fall below one voxel.
    let half_extent_m = (settings.footprint_m * 0.5)
        .min(world_size * 0.5)
        .max(settings.cell_m);
    let cell_m = settings.cell_m;
    if !half_extent_m.is_finite() || half_extent_m <= 0.0 {
        return None;
    }
    let horizontal_f = (half_extent_m * 2.0 / cell_m).round();
    let vertical_f = (settings.vertical_range_m / cell_m).round();
    let max_dimension_f = (usize::MAX - 1) as f64;
    if !horizontal_f.is_finite()
        || !vertical_f.is_finite()
        || horizontal_f < 1.0
        || vertical_f < 1.0
        || horizontal_f > max_dimension_f
        || vertical_f > max_dimension_f
    {
        return None;
    }
    let horizontal = (horizontal_f as usize).max(1) + 1;
    let vertical = (vertical_f as usize).max(1) + 1;
    let samples = horizontal
        .checked_mul(horizontal)
        .and_then(|count| count.checked_mul(vertical))?;
    if samples > settings.max_samples {
        return None;
    }
    Some(VolumetricBakeRequest {
        config: settings.config,
        cell_m,
        half_extent_m,
        vertical_range_m: settings.vertical_range_m,
    })
}

/// Streaming system: keep viewport-visible root tiles available for the bound
/// planet, refine the rocket-facing neighborhood by projected geometric error,
/// generate deterministic geometry from the shared terrain source, and enforce
/// the memory budget. It only updates the streaming resource; it never writes
/// rendered geometry or the rocket's state.
#[expect(
    clippy::too_many_arguments,
    reason = "This streaming system coordinates independent ECS resources, events, and views."
)]
pub(crate) fn stream_terrain_patches(
    mut streaming: ResMut<TerrainStreamingResource>,
    planet_query: Query<(Entity, &PlanetComponent, &PlanetTerrain)>,
    rocket_query: Query<
        (
            &RocketPlanetBinding,
            &RocketPhysicsState,
            &RocketMissionState,
        ),
        PrimaryVehicle,
    >,
    mut ready_events: MessageWriter<TerrainPatchReady>,
    mut cached_events: MessageWriter<TerrainPatchCached>,
    mut evicted_events: MessageWriter<TerrainPatchEvicted>,
    config: Res<TerrainRenderConfig>,
    volumetric_settings: Res<VolumetricGeologySettings>,
    ephemeris_snapshot: Res<EphemerisSnapshot>,
    time: Res<Time>,
    render_origin: Res<RenderOrigin>,
    camera_query: Query<(&Camera, &Transform, &Projection), With<Camera3d>>,
    performance_config: Res<PerformanceMetricsConfig>,
    mut terrain_performance: ResMut<TerrainPerformanceTelemetry>,
    imagery: Res<TerrainImageryResource>,
    cutouts: Res<TerrainMeshCutouts>,
) {
    let instrumentation_enabled = performance_config.instrumentation_enabled();
    terrain_performance.begin_frame(instrumentation_enabled);
    let streaming_started = Instant::now();
    // No rocket yet: keep the manager tidy and return.
    let Some((binding, rocket, mission)) = rocket_query.iter().next() else {
        clear_active_planet_cache(&mut streaming, &mut evicted_events);
        return;
    };
    let Some((planet_entity, planet, planet_terrain)) = planet_query
        .iter()
        .find(|(_, planet, _)| planet.matches_body(&binding.planet_name))
    else {
        clear_active_planet_cache(&mut streaming, &mut evicted_events);
        return;
    };

    if streaming
        .active_planet
        .is_some_and(|active| active != planet_entity)
    {
        let previous_planet = streaming.active_planet.take().expect("checked above");
        for patch in clear_terrain_cache(&mut streaming) {
            evicted_events.write(TerrainPatchEvicted {
                patch,
                planet_entity: previous_planet,
            });
        }
    }
    streaming.active_planet = Some(planet_entity);
    // Share the active planet's single elevation authority. The handle only
    // changes on a planet swap, which already cleared its decode work above.
    streaming.adopt_elevation_source(planet_terrain.source.elevation_tile_source());

    let completion_poll_started = instrumentation_enabled.then(Instant::now);
    let completed_batch = streaming.collect_completed_generation();
    streaming.collect_completed_elevation();
    if let (Some(started), Some(record)) = (
        completion_poll_started,
        terrain_performance.current_mut(instrumentation_enabled),
    ) {
        record.completion_poll_ms += started.elapsed().as_secs_f64() * 1_000.0;
        record.tasks_completed += completed_batch.completed_tiles;
    }

    let radius_m = planet.domain_planet.radius_km as f64 * 1000.0;
    let elevation_bounds = planet_terrain.source.elevation_bounds_m();

    let position_m = rocket.dynamics.position_m;
    let r = position_m.length();
    if r < 1e-6 {
        return;
    }
    // Terrain source coordinates are planet body-fixed geographic coordinates;
    // the rocket state remains planet-centered inertial everywhere else.
    let Some(orientation) =
        ephemeris_snapshot.orientation_for_catalog_body(&planet.domain_planet.name)
    else {
        return;
    };
    let position_bf = planet_inertial_to_body_fixed(position_m, orientation);
    let dir = position_bf.normalize_or_zero();
    // Body-fixed look-ahead along the flight path so payload tiles can be
    // prefetched before the vehicle arrives. Terrain body-fixed and inertial
    // axes differ only by the planet's rotation; the inverse of the shared
    // body-fixed rotation maps the inertial velocity consistently.
    let inertial_to_body = body_fixed_to_planet_inertial_rotation(orientation).inverse();
    let predicted_bf =
        position_bf + inertial_to_body * rocket.dynamics.velocity_mps * ELEVATION_PREFETCH_LEAD_S;
    let ahead_direction = predicted_bf.normalize_or_zero();
    let viewport_started = instrumentation_enabled.then(Instant::now);
    let viewport = terrain_viewport(&camera_query, &render_origin, orientation);
    if let (Some(started), Some(record)) = (
        viewport_started,
        terrain_performance.current_mut(instrumentation_enabled),
    ) {
        record.viewport_culling_ms += started.elapsed().as_secs_f64() * 1_000.0;
    }
    let prelaunch = *mission == RocketMissionState::PreLaunch;
    // The presentation camera determines the visible terrain quality. The
    // launch direction is only a fallback while no usable viewport exists.
    let focus_direction = viewport_focus_direction(viewport.as_ref(), radius_m, dir);
    let lod_camera_position_m = viewport
        .as_ref()
        .map(|viewport| viewport.position_m)
        .unwrap_or(position_bf);
    let altitude_m = (lod_camera_position_m.length() - radius_m).max(0.0);

    // Age the LRU on every presentation frame rather than only on the 30 Hz
    // selection cadence. This keeps eviction order representative of actual
    // residency time during a stationary camera view.
    streaming.manager.tick();
    if let Some(record) = terrain_performance.current_mut(instrumentation_enabled) {
        record.visible_patches = streaming.published.len();
    }
    if !should_reconcile_terrain(
        &streaming.cadence,
        time.elapsed_secs_f64(),
        focus_direction,
        lod_camera_position_m,
        viewport.as_ref().map(|viewport| viewport.half_fov_rad),
        completed_batch.is_reportable(),
    ) {
        return;
    }
    let previous_max_focus_level = streaming.cadence.max_focus_level;
    streaming.cadence = TerrainStreamingCadence {
        last_reconcile_at_s: time.elapsed_secs_f64(),
        focus_direction: Some(focus_direction),
        camera_position_m: Some(lod_camera_position_m),
        half_fov_rad: viewport.as_ref().map(|viewport| viewport.half_fov_rad),
        max_focus_level: previous_max_focus_level,
    };

    // Blend ground and orbital camera distance before evaluating projected
    // error. The selection itself remains a pure f64 domain calculation.
    let ground_distance_m = SURFACE_LOD_DISTANCE_M;
    let orbital_distance_m = (altitude_m + radius_m * 0.05).max(10_000.0);
    let blend = smoothstep(
        SURFACE_LOD_ALTITUDE_THRESHOLD_M * 0.5,
        SURFACE_LOD_ALTITUDE_THRESHOLD_M,
        altitude_m,
    );
    let lod_distance_m =
        ground_distance_m + (orbital_distance_m.max(ground_distance_m) - ground_distance_m) * blend;

    let max_focus_level = lod_for_distance_with_hysteresis(
        streaming.cadence.max_focus_level,
        lod_distance_m,
        radius_m,
    );
    streaming.cadence.max_focus_level = Some(max_focus_level);
    let camera_projection = CameraProjection {
        position_m: lod_camera_position_m,
        vertical_fov_rad: viewport
            .as_ref()
            .map_or(FOV_RAD, |viewport| viewport.vertical_fov_rad),
        viewport_height_px: viewport
            .as_ref()
            .map_or(SCREEN_HEIGHT_PX, |viewport| viewport.viewport_height_px),
    };
    let culling_started = instrumentation_enabled.then(Instant::now);
    let (mut errors, culling) = if let Some(viewport) = viewport.as_ref() {
        projected_errors_for_viewport(
            viewport,
            max_focus_level,
            radius_m,
            camera_projection,
            planet_terrain.source.as_ref(),
            elevation_bounds,
        )
    } else {
        (
            projected_errors_for_focus(
                focus_direction,
                max_focus_level,
                radius_m,
                camera_projection,
                planet_terrain.source.as_ref(),
            ),
            TerrainCullingStats::default(),
        )
    };
    if let (Some(started), Some(record)) = (
        culling_started,
        terrain_performance.current_mut(instrumentation_enabled),
    ) {
        record.viewport_culling_ms += started.elapsed().as_secs_f64() * 1_000.0;
    }
    let lod_selection_started = instrumentation_enabled.then(Instant::now);
    apply_selection_hysteresis(&mut errors, &streaming.target_leaves);
    retain_visible_detail_errors(
        &mut errors,
        &streaming.target_leaves,
        &streaming.generated,
        viewport.as_ref(),
        radius_m,
        elevation_bounds,
    );
    let mut state = QuadtreePatchState {
        ready: streaming.generated.keys().copied().collect(),
        // Roots remain the complete fallback coverage even when the camera is
        // near the surface and child selection is sparse.
        visible: TerrainPatch::roots().into_iter().collect(),
    };
    // The traversal asks for the same patch budget repeatedly: once when a
    // candidate splits and once for every balance-closure sibling. Cache the
    // land test for this pass so each patch footprint is sampled at most once.
    let land_cache: std::cell::RefCell<HashMap<TerrainPatch, bool>> =
        std::cell::RefCell::new(HashMap::new());
    let mut selection = select_quadtree_leaves(
        &state,
        &errors,
        QuadtreeSelectionConfig {
            max_level: max_focus_level,
            max_projected_error_px: SCREEN_ERROR_PX,
            max_neighbor_level_difference: 1,
            max_target_leaves: MAX_VIEWPORT_TARGET_LEAVES,
            max_requested_bytes: streaming.budget_bytes,
        },
        |patch| {
            let has_land = *land_cache
                .borrow_mut()
                .entry(*patch)
                .or_insert_with(|| patch_has_land(*patch, planet_terrain.source.as_ref()));
            estimated_patch_bytes_with_land(*patch, config.patch_resolution_for(*patch), has_land)
        },
    );

    // Geometry caches include the stitch index pattern. Never destroy a
    // published variant during a render handoff: its skirt remains a safe
    // fallback until the patch leaves publication and can be regenerated.
    let stale_stitch_variants = stale_cached_stitch_variants(&streaming, &selection.target_leaves);
    let stale_stitch_variant_count = stale_stitch_variants.len();
    let invalidated_stitch_variants = !stale_stitch_variants.is_empty();
    for patch in stale_stitch_variants {
        streaming.manager.mark_cached(&patch);
        streaming.manager.evict(&patch);
        streaming.generated.remove(&patch);
        evicted_events.write(TerrainPatchEvicted {
            patch,
            planet_entity,
        });
    }
    streaming.manager.sweep_evicted();
    if invalidated_stitch_variants {
        // Eviction only changes which cached patches are ready. The balanced
        // cover and its request set are unchanged, so refresh the ready-cover
        // leaves directly instead of repeating the projected-error traversal.
        state.ready = streaming.generated.keys().copied().collect();
        let refreshed = visible_leaves_for_cover(&selection.target_leaves, &state);
        selection.visible_leaves = refreshed;
    }
    let lod_splits = selection
        .target_leaves
        .iter()
        .filter(|patch| {
            patch
                .parent()
                .is_some_and(|parent| streaming.target_leaves.contains(&parent))
        })
        .count();
    let lod_merges = streaming
        .target_leaves
        .iter()
        .filter(|patch| {
            patch
                .parent()
                .is_some_and(|parent| selection.target_leaves.contains(&parent))
        })
        .count();
    streaming.target_leaves = selection.target_leaves.clone();
    if let (Some(started), Some(record)) = (
        lod_selection_started,
        terrain_performance.current_mut(instrumentation_enabled),
    ) {
        record.lod_selection_ms += started.elapsed().as_secs_f64() * 1_000.0;
        record.visible_candidates += culling
            .candidates
            .saturating_sub(culling.horizon_rejected + culling.frustum_rejected);
        record.culled_nodes += culling.horizon_rejected + culling.frustum_rejected;
        record.lod_evaluations += errors.len();
        record.lod_splits += lod_splits;
        record.lod_merges += lod_merges;
    }

    // Retain the focused root as an asynchronous fallback even when the launch
    // camera is temporarily blocked by vehicle geometry. This is bounded to one
    // root and prevents a prelaunch view from losing all ground coverage.
    let scheduling_started = instrumentation_enabled.then(Instant::now);
    let focused_root = TerrainPatch::for_direction(focus_direction, 0);
    let mut requested =
        root_requests_for_viewport(focused_root, viewport.as_ref(), radius_m, elevation_bounds);
    for patch in selection.requested.iter().copied().filter(|patch| {
        patch_intersects_viewport(*patch, viewport.as_ref(), radius_m, elevation_bounds)
    }) {
        add_viewport_lod_group(patch, &selection.requested, &mut requested);
    }

    // The camera can move before a queued refinement finishes. Cancel obsolete
    // unfinished tasks now; completed geometry follows the cache lifecycle below
    // so it can still be reused if the patch becomes visible again.
    let cancellation = streaming.cancel_unrequested(&requested);

    // A task may have completed just before the target changed. Keep that
    // geometry reusable, but make it eligible for budget eviction rather than
    // letting an unpublished Ready patch accumulate indefinitely.
    let stale_ready: Vec<_> = streaming
        .manager
        .patch_states()
        .filter_map(|(patch, state)| {
            (state == PatchState::Ready
                && !requested.contains(&patch)
                && !streaming.published.contains(&patch))
            .then_some(patch)
        })
        .collect();
    for patch in stale_ready {
        streaming.manager.mark_cached(&patch);
    }

    let mut duplicate_requests = 0;
    for patch in &requested {
        if streaming.manager.state_of(patch) == Some(PatchState::Requested) {
            duplicate_requests += 1;
        }
        let size_bytes = estimated_patch_bytes_for(
            *patch,
            config.patch_resolution_for(*patch),
            planet_terrain.source.as_ref(),
        );
        streaming.manager.request(*patch, size_bytes);
    }

    // Prioritize only missing work. Re-sorting the entire resident ancestor
    // chain wastes viewport tests and trigonometry on every reconciliation.
    let generation_candidates: BTreeSet<_> = requested
        .iter()
        .copied()
        .filter(|patch| {
            patch_needs_geometry(
                streaming.manager.state_of(patch),
                streaming.generated.contains_key(patch),
            )
        })
        .collect();
    let generation_order = prioritize_generation_requests(
        &generation_candidates,
        &streaming.published,
        &selection.target_leaves,
        focus_direction,
        focused_root,
        viewport.as_ref(),
        radius_m,
        elevation_bounds,
    );
    if let (Some(started), Some(record)) = (
        scheduling_started,
        terrain_performance.current_mut(instrumentation_enabled),
    ) {
        record.scheduling_ms += started.elapsed().as_secs_f64() * 1_000.0;
        record.requests += requested.len();
        record.duplicate_requests += duplicate_requests;
        record.tasks_cancelled += cancellation.total();
    }
    let task_admission_started = instrumentation_enabled.then(Instant::now);
    let task_pool = AsyncComputeTaskPool::get();
    // Reserve one worker while payload coverage is still incomplete, otherwise
    // continuous geometry bakes keep every worker busy and the regional DEM is
    // never sampled. The reservation ends once requested coverage is resident.
    let reserve_elevation_worker = streaming.elevation_source.is_some()
        && (!streaming.elevation_inflight.is_empty()
            || streaming.elevation_covered_patches > streaming.elevation_resident_patches);
    let geometry_workers = task_pool
        .thread_num()
        .saturating_sub(usize::from(reserve_elevation_worker));
    let generation_limit = generation_capacity(geometry_workers, streaming.inflight.len());
    let batch = generation_batch(
        &generation_order,
        &streaming.manager,
        &streaming.generated,
        generation_limit,
    );
    let tasks_started = batch.len();
    let land_cover = streaming.land_cover.clone();
    let soil = streaming.soil.clone();
    let surface_fields = streaming.surface_fields.clone();
    let cutouts = cutouts.cutouts().to_vec();
    for patch in batch {
        let stitch_edges = stitch_edges_for(patch, &selection.target_leaves);
        streaming.begin_bake(
            TerrainPatchBakeRequest {
                patch,
                source: planet_terrain.source.clone(),
                radius_m,
                resolution: config.patch_resolution_for(patch),
                skirt_depth_m: config.skirt_depth_m,
                stitched_edges: stitch_edges,
                land_cover: land_cover.clone(),
                soil: soil.clone(),
                surface_fields: surface_fields.clone(),
                volumetric: volumetric_bake_for(patch, radius_m, &volumetric_settings),
                cutouts: cutouts.clone(),
            },
            task_pool,
        );
    }
    if let (Some(started), Some(record)) = (
        task_admission_started,
        terrain_performance.current_mut(instrumentation_enabled),
    ) {
        record.task_admission_ms += started.elapsed().as_secs_f64() * 1_000.0;
        record.tasks_started += tasks_started;
    }

    // Publish only a complete ready leaf cover. Cached child meshes are never
    // spawned until every sibling can replace the parent, preventing z-fighting
    // and blank-space transitions.
    let publication_started = instrumentation_enabled.then(Instant::now);
    let patches_published = publish_ready_cover(
        &mut streaming,
        selection.visible_leaves,
        &requested,
        planet_entity,
        &mut ready_events,
        &mut cached_events,
    );
    if let (Some(started), Some(record)) = (
        publication_started,
        terrain_performance.current_mut(instrumentation_enabled),
    ) {
        record.publication_ms += started.elapsed().as_secs_f64() * 1_000.0;
        record.visible_patches = streaming.published.len();
        record.patches_published += patches_published;
    }

    let eviction_started = instrumentation_enabled.then(Instant::now);
    // The complete requested chain is progressive render fallback. It may
    // temporarily exceed the cache budget but must never be evicted mid-handoff.
    let evicted = enforce_streaming_budget(
        &mut streaming,
        &requested,
        planet_entity,
        &mut evicted_events,
    );
    if let (Some(started), Some(record)) = (
        eviction_started,
        terrain_performance.current_mut(instrumentation_enabled),
    ) {
        record.eviction_ms += started.elapsed().as_secs_f64() * 1_000.0;
        record.patches_evicted += stale_stitch_variant_count + evicted;
    }

    // Elevation payload decoding is strictly lower priority than geometry
    // publication: it only spends worker capacity that geometry left idle this
    // frame, and installing a tile never changes the geometry request set or
    // delays a mesh upload.
    if let Some(source) = streaming.elevation_source.clone() {
        let mut tile_requests = elevation_tile_requests(&source, requested.iter().copied());
        if ahead_direction.length_squared() > 0.5 {
            if let Some(tile) = source.covering_tile_for_direction(ahead_direction) {
                if !source.is_resident(tile.patch) {
                    tile_requests.insert(tile.patch);
                }
            }
        }
        streaming.cancel_unrequested_elevation(&tile_requests);
        let mut covered = 0usize;
        let mut resident = 0usize;
        for patch in &requested {
            if let Some(tile) = source.covering_tile_for(patch) {
                covered += 1;
                if source.is_resident(tile.patch) {
                    resident += 1;
                }
            }
        }
        streaming.elevation_covered_patches = covered;
        streaming.elevation_resident_patches = resident;
        streaming.elevation_pending = tile_requests
            .iter()
            .copied()
            .filter(|tile| !streaming.elevation_inflight.contains_key(tile))
            .collect();
        let ordered = prioritize_elevation_requests(&streaming.elevation_pending, focus_direction);
        let capacity = elevation_capacity(
            task_pool.thread_num(),
            streaming.inflight.len(),
            streaming.elevation_inflight.len(),
        );
        for patch in ordered.into_iter().take(capacity) {
            let Some(path) = source.resolved_payload_path(&patch) else {
                continue;
            };
            streaming.begin_elevation_load(ElevationTileRequest { patch, path }, task_pool);
        }
    } else {
        streaming.elevation_covered_patches = 0;
        streaming.elevation_resident_patches = 0;
        streaming.elevation_pending.clear();
    }

    if let Some(metrics) = streaming.metrics(
        &requested,
        &selection.target_leaves,
        completed_batch,
        cancellation,
        evicted,
        prelaunch,
        max_focus_level,
        culling,
        streaming_started.elapsed().as_secs_f64() * 1_000.0,
        imagery.metrics(),
    ) {
        metrics.log();
    }
}

/// Drop the active planet's resident patches and emit one eviction per patch.
///
/// Used when no rocket or matching planet exists so the cache never holds
/// geometry for a body that is no longer bound.
fn clear_active_planet_cache(
    streaming: &mut TerrainStreamingResource,
    evicted_events: &mut MessageWriter<TerrainPatchEvicted>,
) {
    let active_planet = streaming.active_planet.take();
    let evicted = clear_terrain_cache(streaming);
    if let Some(planet_entity) = active_planet {
        for patch in evicted {
            evicted_events.write(TerrainPatchEvicted {
                patch,
                planet_entity,
            });
        }
    }
}

/// Publish only the complete ready leaf cover: mark departed leaves cached,
/// mark arrived leaves visible, and return how many were published. Keeping a
/// parent published until every sibling is ready prevents z-fighting and
/// blank-space transitions.
fn publish_ready_cover(
    streaming: &mut TerrainStreamingResource,
    visible_leaves: BTreeSet<TerrainPatch>,
    requested: &BTreeSet<TerrainPatch>,
    planet_entity: Entity,
    ready_events: &mut MessageWriter<TerrainPatchReady>,
    cached_events: &mut MessageWriter<TerrainPatchCached>,
) -> usize {
    let current_visible: BTreeSet<_> = visible_leaves
        .into_iter()
        .filter(|patch| requested.contains(patch))
        .collect();
    let departed: Vec<_> = streaming
        .published
        .difference(&current_visible)
        .copied()
        .collect();
    for patch in departed {
        streaming.manager.mark_cached(&patch);
        cached_events.write(TerrainPatchCached {
            patch,
            planet_entity,
        });
    }
    let arrived: Vec<_> = current_visible
        .difference(&streaming.published)
        .copied()
        .collect();
    let patches_published = arrived.len();
    for patch in arrived {
        streaming.manager.mark_visible(&patch);
        ready_events.write(TerrainPatchReady {
            patch,
            planet_entity,
        });
    }
    streaming.published = current_visible;
    patches_published
}

/// Enforce the cache budget while protecting the progressive fallback chain,
/// dropping evicted geometry and emitting an eviction per patch. Returns the
/// number of patches evicted.
fn enforce_streaming_budget(
    streaming: &mut TerrainStreamingResource,
    protected: &BTreeSet<TerrainPatch>,
    planet_entity: Entity,
    evicted_events: &mut MessageWriter<TerrainPatchEvicted>,
) -> usize {
    let budget = streaming.budget_bytes;
    let evicted = streaming
        .manager
        .enforce_memory_budget_protecting(budget, protected);
    for patch in &evicted {
        streaming.generated.remove(patch);
        evicted_events.write(TerrainPatchEvicted {
            patch: *patch,
            planet_entity,
        });
    }
    evicted.len()
}

fn build_streamed_patch_geometry(
    patch: &TerrainPatch,
    source: &dyn TerrainSource,
    radius_m: f64,
    resolution: u32,
    skirt_depth_m: f64,
    stitched_edges: &[PatchEdge],
    cutouts: &[TerrainMeshCutout],
) -> PatchGeometry {
    // Roots and refinements always use the same source field. Cold-start work
    // remains asynchronous and throttled by the caller.
    build_patch_geometry_with_cutouts(
        patch,
        source,
        radius_m,
        resolution,
        skirt_depth_m,
        stitched_edges,
        cutouts,
    )
}

/// Keep terrain generation within the explicit async-worker budget. Submitting
/// more jobs than workers only queues expensive bakes and starves the
/// render/simulation task pools on a cold start.
fn generation_capacity(worker_count: usize, inflight_count: usize) -> usize {
    worker_count
        .saturating_sub(inflight_count)
        .min(MAX_TERRAIN_TASKS_PER_FRAME)
}

/// Admit payload decodes without letting continuous geometry bakes starve them
/// forever. Geometry keeps priority while a worker is free, but when the pool is
/// saturated one decode may queue if none is already in flight. That bounds
/// elevation in-flight work to one until capacity opens, rather than adding one
/// job every frame.
fn elevation_capacity(
    worker_count: usize,
    geometry_inflight: usize,
    elevation_inflight: usize,
) -> usize {
    let workers = worker_count.max(1);
    let available = workers.saturating_sub(geometry_inflight + elevation_inflight);
    if available > 0 {
        available.min(MAX_ELEVATION_TILES_PER_FRAME)
    } else if elevation_inflight == 0 {
        1
    } else {
        0
    }
}

fn patch_needs_geometry(state: Option<PatchState>, has_geometry: bool) -> bool {
    matches!(state, Some(PatchState::Requested)) && !has_geometry
}

/// Drop every patch state associated with the current terrain owner. Render
/// eviction events are emitted by the caller because this pure cleanup step
/// does not know which planet owns the cache.
fn clear_terrain_cache(streaming: &mut TerrainStreamingResource) -> Vec<TerrainPatch> {
    streaming.inflight.clear();

    let managed: Vec<_> = streaming.manager.patch_states().collect();
    for (patch, state) in managed {
        match state {
            PatchState::Requested | PatchState::Generating | PatchState::Loading => {
                streaming.manager.cancel_pending(&patch);
            }
            PatchState::Ready | PatchState::Visible | PatchState::Cached => {
                streaming.manager.mark_cached(&patch);
                streaming.manager.evict(&patch);
            }
            PatchState::Evicted => {}
        }
    }
    streaming.manager.sweep_evicted();

    let evicted = streaming.generated.keys().copied().collect();
    streaming.generated.clear();
    streaming.published.clear();
    streaming.target_leaves = TerrainPatch::roots().into_iter().collect();
    streaming.cadence = TerrainStreamingCadence::default();
    streaming.clear_elevation_work();
    streaming.elevation_source = None;
    evicted
}

fn generation_batch(
    ordered_window: &[TerrainPatch],
    manager: &TerrainPatchManager,
    generated: &HashMap<TerrainPatch, CachedTerrainGeometry>,
    limit: usize,
) -> Vec<TerrainPatch> {
    ordered_window
        .iter()
        .copied()
        .filter(|patch| {
            patch_needs_geometry(manager.state_of(patch), generated.contains_key(patch))
        })
        .take(limit)
        .collect()
}

/// Order existing requests by the next visible improvement they unlock. A
/// complete child group must be ready before it can replace its rendered parent,
/// so scheduling broad low-level viewport work first leaves the screen coarse
/// even while useful child tiles wait in the queue.
#[expect(
    clippy::too_many_arguments,
    reason = "Priority combines immutable selection, publication, camera, and source-bound inputs without introducing a duplicate streaming resource."
)]
fn prioritize_generation_requests(
    requested: &BTreeSet<TerrainPatch>,
    published: &BTreeSet<TerrainPatch>,
    target_leaves: &BTreeSet<TerrainPatch>,
    focus_direction: DVec3,
    focused_root: TerrainPatch,
    viewport: Option<&TerrainViewport>,
    radius_m: f64,
    elevation_bounds: ElevationBounds,
) -> Vec<TerrainPatch> {
    let mut ordered: Vec<_> = requested.iter().copied().collect();
    ordered.sort_by_cached_key(|patch| {
        let (tier, anchor) =
            generation_priority_group(*patch, published, target_leaves, focus_direction);
        (
            (
                tier,
                !patch_intersects_viewport(anchor, viewport, radius_m, elevation_bounds),
                anchor.level == 0 && anchor != focused_root,
                // Distance to the camera's surface focus before refinement
                // depth. Terrain streaming is a chain: a level-14 group cannot
                // publish until levels 13..0 below it are published, and only
                // four workers can bake at once. Ordering by level first spent
                // every batch on the distant shallow cover, so the ground the
                // player is standing on stayed on multi-kilometre patches for
                // tens of seconds after launch (0.3.39 device log: focus_lod=14
                // while visible_lods stopped at 11-12). Nearest refinement first
                // fills the near field, then walks outward.
                angular_distance_key(anchor.center_direction(), focus_direction),
                anchor.level,
                anchor.face,
                anchor.tile_y,
                anchor.tile_x,
            ),
            (
                patch.level,
                angular_distance_key(patch.center_direction(), focus_direction),
                patch.face,
                patch.tile_y,
                patch.tile_x,
            ),
        )
    });
    ordered
}

fn generation_priority_group(
    patch: TerrainPatch,
    published: &BTreeSet<TerrainPatch>,
    target_leaves: &BTreeSet<TerrainPatch>,
    focus_direction: DVec3,
) -> (u8, TerrainPatch) {
    // A refinement cannot become visible until its complete parent chain is
    // ready. Cold-starting with a deep focus tile therefore leaves the entire
    // viewport blank for multiple task batches. Publish the requested coarse
    // roots first; subsequent work retains the normal replacement priority.
    if patch.level == 0 && !published.contains(&patch) {
        return (0, patch);
    }
    let Some(parent) = patch.parent() else {
        return (2, patch);
    };

    if published.contains(&parent) && !target_leaves.contains(&parent) {
        return (0, parent);
    }

    if TerrainPatch::for_direction(focus_direction, parent.level) == parent {
        return (1, parent);
    }

    (2, patch)
}

/// The set of finest payload tile addresses covering `patches` that are not
/// already resident. Multiple patches commonly resolve to the same tile.
fn elevation_tile_requests(
    source: &TileElevationSource,
    patches: impl IntoIterator<Item = TerrainPatch>,
) -> BTreeSet<TerrainPatch> {
    patches
        .into_iter()
        .filter_map(|patch| source.covering_tile_for(&patch).map(|tile| tile.patch))
        .filter(|tile| !source.is_resident(*tile))
        .collect()
}

/// Order payload tiles by angular proximity to the focus and then by a stable
/// address so decode admission is deterministic.
fn prioritize_elevation_requests(
    tiles: &BTreeSet<TerrainPatch>,
    focus_direction: DVec3,
) -> Vec<TerrainPatch> {
    let mut ordered: Vec<_> = tiles.iter().copied().collect();
    ordered.sort_by_cached_key(|tile| {
        (
            angular_distance_key(tile.center_direction(), focus_direction),
            tile.level,
            tile.face,
            tile.tile_y,
            tile.tile_x,
        )
    });
    ordered
}

/// Adopt the active planet's optional elevation payload source at startup.
/// This shares the exact handle collision and rendering already sample.
pub(crate) fn share_elevation_tile_source(
    planet_query: Query<&PlanetTerrain>,
    mut streaming: ResMut<TerrainStreamingResource>,
) {
    let source = planet_query
        .iter()
        .find_map(|terrain| terrain.source.elevation_tile_source());
    streaming.adopt_elevation_source(source);
}

/// Default native measured land-cover directory. Every `.clcvr` package is
/// loaded in file-name order so overlapping regional coverage is deterministic.
/// When no package is present, vegetation placement falls back to the source's
/// climate-derived density.
pub const DEFAULT_LAND_COVER_DIR: &str = VegetationConfig::DEFAULT.land_cover_dir;

/// Load the optional measured land-cover packages at startup (native only).
/// Browser builds keep the climate-density fallback path.
#[cfg(feature = "dem")]
pub(crate) fn load_default_land_cover(mut streaming: ResMut<TerrainStreamingResource>) {
    let directory = shipped_paths::resolve(DEFAULT_LAND_COVER_DIR);
    let Ok(entries) = std::fs::read_dir(directory) else {
        streaming.set_land_cover(None);
        return;
    };
    let mut paths = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "clcvr")
        })
        .collect::<Vec<_>>();
    paths.sort();
    let mut packages = Vec::new();
    for path in paths {
        match LandCoverPackage::from_path(&path) {
            Ok(package) => packages.push(package),
            Err(error) => warn!(
                "land-cover package {:?} unavailable ({error:?}); skipping",
                path
            ),
        }
    }
    if packages.is_empty() {
        streaming.set_land_cover(None);
    } else {
        info!(
            "land-cover packages loaded: {} from {}",
            packages.len(),
            DEFAULT_LAND_COVER_DIR
        );
        streaming.set_land_cover(Some(Arc::new(LandCoverSet::new(packages))));
    }
}

/// Load the optional measured soil-texture packages at startup (native only).
/// Browser builds keep the source-derived material path unchanged.
#[cfg(feature = "dem")]
pub(crate) fn load_default_soil(mut streaming: ResMut<TerrainStreamingResource>) {
    let directory = shipped_paths::resolve(DEFAULT_SOIL_DIR);
    let Ok(entries) = std::fs::read_dir(directory) else {
        streaming.set_soil(None);
        return;
    };
    let mut paths = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "cssoil")
        })
        .collect::<Vec<_>>();
    paths.sort();
    let mut packages = Vec::new();
    for path in paths {
        match SoilPackage::from_path(&path) {
            Ok(package) => packages.push(package),
            Err(error) => warn!("soil package {:?} unavailable ({error:?}); skipping", path),
        }
    }
    if packages.is_empty() {
        streaming.set_soil(None);
    } else {
        info!(
            "soil packages loaded: {} from {}",
            packages.len(),
            DEFAULT_SOIL_DIR
        );
        streaming.set_soil(Some(Arc::new(SoilSet::new(packages))));
    }
}

/// Load the optional measured water/canopy packages at startup (native only).
#[cfg(feature = "dem")]
pub(crate) fn load_default_surface_fields(mut streaming: ResMut<TerrainStreamingResource>) {
    let directory = shipped_paths::resolve(DEFAULT_SURFACE_FIELDS_DIR);
    let Ok(entries) = std::fs::read_dir(directory) else {
        streaming.set_surface_fields(None);
        return;
    };
    let mut paths = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "cssfld")
        })
        .collect::<Vec<_>>();
    paths.sort();
    let mut packages = Vec::new();
    for path in paths {
        match SurfaceFieldsPackage::from_path(&path) {
            Ok(package) => packages.push(package),
            Err(error) => warn!(
                "surface-field package {:?} unavailable ({error:?}); skipping",
                path
            ),
        }
    }
    if packages.is_empty() {
        streaming.set_surface_fields(None);
    } else {
        info!(
            "surface-field packages loaded: {} from {}",
            packages.len(),
            DEFAULT_SURFACE_FIELDS_DIR
        );
        streaming.set_surface_fields(Some(Arc::new(SurfaceFieldsSet::new(packages))));
    }
}

fn angular_distance_key(center_direction: DVec3, focus_direction: DVec3) -> u64 {
    ((1.0 - center_direction.dot(focus_direction)).max(0.0) * 1_000_000.0) as u64
}

fn estimated_patch_bytes(patch: TerrainPatch, resolution: u32) -> u64 {
    let resolution = u64::from(resolution.max(2));
    let vertices = resolution * resolution + 4 * (resolution - 1);
    let indices = 6 * ((resolution - 1) * (resolution - 1) + 4 * (resolution - 1));
    let mut terrain_bytes = vertices * (DOMAIN_BYTES_PER_VERTEX + RENDER_BYTES_PER_VERTEX)
        + indices * 2 * BYTES_PER_INDEX;
    if supports_local_surfaces(patch.level) {
        terrain_bytes += LOCAL_SURFACE_MAP_BYTES + max_river_mesh_bytes(resolution as u32);
    } else if supports_coarse_albedo(patch.level) {
        terrain_bytes += COARSE_ALBEDO_MAP_BYTES;
    }
    terrain_bytes + vegetation_reservation_bytes(patch.level)
}

/// Conservative vegetation reservation for one LOD tier. Kept separate so the
/// water-aware estimator can subtract exactly the tier that cannot be built.
fn vegetation_reservation_bytes(patch_level: u32) -> u64 {
    // Full-density scatter (trees, ground cover, and rocks) is reserved on close
    // patches. Coarser patches between the tree and ground-cover gates build a
    // tree-only mesh; far-field patches below the full-tree gate build a small
    // impostor mesh. Each tier's capped cost is reserved so no generated
    // vegetation resides outside the accounted patch budget.
    if patch_level >= VEGETATION_GROUND_COVER_MIN_PATCH_LEVEL {
        MAX_VEGETATION_MESH_BYTES
    } else if patch_level >= VEGETATION_MIN_PATCH_LEVEL {
        MAX_COARSE_VEGETATION_MESH_BYTES
    } else if patch_level >= VEGETATION_IMPOSTOR_MIN_PATCH_LEVEL {
        MAX_IMPOSTOR_VEGETATION_MESH_BYTES
    } else {
        0
    }
}

/// Patch budget for a real terrain source. Open-ocean patches build no trees,
/// grass or rocks, so reserving the full vegetation mesh there wasted most of
/// the Android budget: the device log showed `water=155` of 221 visible patches
/// while near-field refinement stopped at LOD 12 for lack of bytes. The check
/// is conservative (25 samples across the patch) and only removes the
/// vegetation reserve; geometry and material maps are still charged.
fn estimated_patch_bytes_for(
    patch: TerrainPatch,
    resolution: u32,
    source: &dyn TerrainSource,
) -> u64 {
    estimated_patch_bytes_with_land(patch, resolution, patch_has_land(patch, source))
}

/// Patch budget from an already-known land flag, so a selection pass can memoize
/// the footprint test instead of repeating it per split candidate.
fn estimated_patch_bytes_with_land(patch: TerrainPatch, resolution: u32, has_land: bool) -> u64 {
    let full = estimated_patch_bytes(patch, resolution);
    let vegetation = vegetation_reservation_bytes(patch.level);
    if has_land || vegetation == 0 {
        full
    } else {
        full - vegetation
    }
}

/// Whether any part of a patch is land according to the source's *overview*
/// field. A 5x5 footprint is deliberately dense enough that a small island is
/// not silently denied its vegetation budget.
///
/// This must stay on the overview path. The full `surface_class`/`height_m`
/// sample runs erosion and hydrology tile construction, and the quadtree
/// traversal evaluates this closure for every split candidate and its balance
/// closure on the render thread. Sampling the full surface there built erosion
/// tiles during LOD selection and collapsed the device frame rate right after
/// the 07bdb5d build. Overview heights are side-effect free and are the correct
/// scale for a budget classification; the vegetation build itself still decides
/// placement from the authoritative surface.
fn patch_has_land(patch: TerrainPatch, source: &dyn TerrainSource) -> bool {
    let (u0, v0, u1, v1) = patch.uv_bounds();
    for j in 0..5 {
        for i in 0..5 {
            let u = u0 + (u1 - u0) * i as f64 / 4.0;
            let v = v0 + (v1 - v0) * j as f64 / 4.0;
            let direction = face_uv_to_direction(patch.face, u, v);
            let (latitude_deg, longitude_deg) = direction_to_lat_lon(direction);
            if source.overview_height_m(latitude_deg, longitude_deg)
                > source.sea_level_height_m(latitude_deg, longitude_deg)
            {
                return true;
            }
        }
    }
    false
}

fn patch_neighborhood(focus: TerrainPatch) -> BTreeSet<TerrainPatch> {
    let mut patches = BTreeSet::from([focus]);
    for edge in PatchEdge::ALL {
        let neighbor = focus.neighbor(edge).patch;
        patches.insert(neighbor);
        let perpendicular_edges = match edge {
            PatchEdge::West | PatchEdge::East => [PatchEdge::South, PatchEdge::North],
            PatchEdge::South | PatchEdge::North => [PatchEdge::West, PatchEdge::East],
        };
        for side in perpendicular_edges {
            patches.insert(neighbor.neighbor(side).patch);
        }
    }
    patches
}

fn stitch_edges_for(patch: TerrainPatch, leaves: &BTreeSet<TerrainPatch>) -> Vec<PatchEdge> {
    PatchEdge::ALL
        .into_iter()
        .filter(|edge| {
            let neighbor_at_patch_level = patch.neighbor(*edge).patch;
            // The stitch is needed when the neighbor at this patch's level is
            // covered by a coarser leaf. On a balanced cover (level difference
            // at most one) that leaf is exactly the neighbor's parent, so the
            // membership test replaces scanning the whole leaf set.
            neighbor_at_patch_level
                .parent()
                .is_some_and(|parent| leaves.contains(&parent))
        })
        .collect()
}

fn stitch_mask(edges: &[PatchEdge]) -> u8 {
    edges.iter().fold(0, |mask, edge| {
        mask | match edge {
            PatchEdge::West => 1,
            PatchEdge::East => 1 << 1,
            PatchEdge::South => 1 << 2,
            PatchEdge::North => 1 << 3,
        }
    })
}

fn stale_cached_stitch_variants(
    streaming: &TerrainStreamingResource,
    target_leaves: &BTreeSet<TerrainPatch>,
) -> Vec<TerrainPatch> {
    target_leaves
        .iter()
        .copied()
        .filter(|patch| {
            !streaming.published.contains(patch)
                && matches!(
                    streaming.manager.state_of(patch),
                    Some(PatchState::Ready | PatchState::Visible | PatchState::Cached)
                )
        })
        .filter(|patch| {
            streaming.generated.get(patch).is_some_and(|cached| {
                cached.stitch_mask != stitch_mask(&stitch_edges_for(*patch, target_leaves))
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::services::cube_sphere::build_patch_geometry_with_stitches;
    use crate::domain::services::cube_sphere::{face_uv_to_direction, CubeFace};
    #[cfg(feature = "dem")]
    use crate::domain::services::terrain_source::EarthTerrainSource;
    use crate::infrastructure::bevy_adapters::terrain::surface::LOCAL_SURFACE_MIN_PATCH_LEVEL;

    #[derive(Debug)]
    struct DivergentOverviewSource;

    fn test_elevation_bounds() -> ElevationBounds {
        ElevationBounds::new(-10_036.0, 20_024.0)
    }

    fn test_viewport(
        position_m: DVec3,
        forward: DVec3,
        half_fov_rad: f64,
        vertical_fov_rad: f64,
    ) -> TerrainViewport {
        let half_horizontal_fov_rad = half_fov_rad + VIEWPORT_PREFETCH_MARGIN_RAD;
        let half_vertical_fov_rad = vertical_fov_rad * 0.5 + VIEWPORT_PREFETCH_MARGIN_RAD;
        TerrainViewport {
            position_m,
            forward,
            right: DVec3::X,
            up: DVec3::Y,
            half_fov_rad,
            vertical_fov_rad,
            viewport_height_px: 1_080.0,
            horizontal_tan: half_horizontal_fov_rad.tan(),
            vertical_tan: half_vertical_fov_rad.tan(),
            horizontal_sec: half_horizontal_fov_rad.cos().recip(),
            vertical_sec: half_vertical_fov_rad.cos().recip(),
        }
    }

    #[derive(Debug)]
    struct BoundedTerrainSource(ElevationBounds);

    impl TerrainSource for BoundedTerrainSource {
        fn height_m(&self, _latitude_deg: f64, _longitude_deg: f64) -> f64 {
            0.0
        }

        fn elevation_bounds_m(&self) -> ElevationBounds {
            self.0
        }
    }

    impl TerrainSource for DivergentOverviewSource {
        fn height_m(&self, _latitude_deg: f64, _longitude_deg: f64) -> f64 {
            125.0
        }

        fn elevation_bounds_m(&self) -> ElevationBounds {
            ElevationBounds::new(125.0, 125.0)
        }

        fn overview_height_m(&self, _latitude_deg: f64, _longitude_deg: f64) -> f64 {
            -250.0
        }
    }

    #[test]
    fn every_render_lod_uses_the_authoritative_terrain_height() {
        let source = DivergentOverviewSource;
        let config = TerrainRenderConfig {
            patch_resolution: 3,
            ..default()
        };

        for level in [0, 7, 8, MAX_PATCH_LEVEL] {
            let patch = TerrainPatch::for_direction(DVec3::Z, level);
            let geometry = build_patch_geometry_with_stitches(
                &patch,
                &source,
                6_371_000.0,
                config.patch_resolution,
                config.skirt_depth_m,
                &[],
            );
            assert!(geometry.positions.iter().take(9).all(|position| {
                (DVec3::from_array(*position).length() - 6_371_125.0).abs() < 1e-6
            }));
        }
    }

    #[test]
    fn root_fallback_and_refinement_use_authoritative_height() {
        let source = DivergentOverviewSource;
        let root = TerrainPatch::for_direction(DVec3::Z, 0);
        let child = TerrainPatch::for_direction(DVec3::Z, 1);

        let root_geometry =
            build_streamed_patch_geometry(&root, &source, 6_371_000.0, 3, 5.0, &[], &[]);
        let child_geometry =
            build_streamed_patch_geometry(&child, &source, 6_371_000.0, 3, 5.0, &[], &[]);

        assert!(root_geometry.positions.iter().take(9).all(|position| {
            (DVec3::from_array(*position).length() - 6_371_125.0).abs() < 1e-6
        }));
        assert!(child_geometry.positions.iter().take(9).all(|position| {
            (DVec3::from_array(*position).length() - 6_371_125.0).abs() < 1e-6
        }));
    }

    #[test]
    fn lod_hysteresis_holds_level_inside_transition_band() {
        let radius_m = 6_371_000.0;
        // Stay below the configured ceiling: this exercises the hysteresis
        // band rather than a max-level clamp.
        let level = MAX_PATCH_LEVEL - 2;
        let distance_m = 1_300_000.0;
        let direct = crate::domain::services::cube_sphere::lod_for_distance(
            distance_m,
            radius_m,
            FOV_RAD,
            SCREEN_HEIGHT_PX,
            SCREEN_ERROR_PX,
            level,
        );
        let held = lod_for_distance_with_hysteresis(Some(level), distance_m, radius_m);

        assert!(
            direct < level,
            "test distance must cross the raw LOD threshold"
        );
        assert_eq!(
            held, level,
            "small threshold oscillations must not churn LOD"
        );
    }

    #[test]
    fn stale_requested_patches_are_removed_before_generation() {
        let keep = TerrainPatch::root(CubeFace::PosZ);
        let stale = TerrainPatch::root(CubeFace::NegZ);
        let mut streaming = TerrainStreamingResource::default();
        streaming.manager.request(keep, 1);
        streaming.manager.request(stale, 1);

        assert_eq!(
            streaming
                .cancel_unrequested(&BTreeSet::from([keep]))
                .requested,
            1,
        );

        assert_eq!(
            streaming.manager.state_of(&keep),
            Some(PatchState::Requested)
        );
        assert_eq!(streaming.manager.state_of(&stale), None);
    }

    #[test]
    fn patch_level_distribution_reports_each_selected_lod() {
        let root = TerrainPatch::root(CubeFace::PosZ);
        let children = root.children();
        let distribution = PatchLevelDistribution::from_patches([root, children[0], children[1]]);

        assert_eq!(distribution.0, BTreeMap::from([(0, 1), (1, 2)]));
    }

    #[test]
    fn published_parent_replacement_group_outranks_other_requests() {
        let replacement_parent = TerrainPatch::root(CubeFace::PosZ);
        let focus_parent = TerrainPatch::root(CubeFace::PosX);
        let replacement_children = replacement_parent.children();
        let focus_children = focus_parent.children();
        let requested = BTreeSet::from_iter(replacement_children.into_iter().chain(focus_children));
        let target_leaves = requested.clone();

        let ordered = prioritize_generation_requests(
            &requested,
            &BTreeSet::from([replacement_parent]),
            &target_leaves,
            DVec3::X,
            focus_parent,
            None,
            6_371_000.0,
            test_elevation_bounds(),
        );

        assert_eq!(
            BTreeSet::from_iter(ordered.into_iter().take(4)),
            BTreeSet::from(replacement_children),
            "the complete group needed to replace an on-screen parent must run first"
        );
    }

    #[test]
    fn focus_group_outranks_broad_viewport_requests() {
        let focus_parent = TerrainPatch::root(CubeFace::PosZ);
        let broad_parent = TerrainPatch::root(CubeFace::NegZ);
        let focus_children = focus_parent.children();
        let broad_children = broad_parent.children();
        let requested = BTreeSet::from_iter(focus_children.into_iter().chain(broad_children));
        let target_leaves = requested.clone();

        let ordered = prioritize_generation_requests(
            &requested,
            &BTreeSet::new(),
            &target_leaves,
            DVec3::Z,
            focus_parent,
            None,
            6_371_000.0,
            test_elevation_bounds(),
        );

        assert_eq!(
            BTreeSet::from_iter(ordered.into_iter().take(4)),
            BTreeSet::from(focus_children),
            "camera-facing sibling groups must outrank broad viewport coverage"
        );
    }

    #[test]
    fn cold_start_roots_outrank_deep_focus_refinement() {
        let focused_root = TerrainPatch::root(CubeFace::PosZ);
        let requested = BTreeSet::from_iter(
            TerrainPatch::roots()
                .into_iter()
                .chain(focused_root.children()),
        );
        let target_leaves = BTreeSet::from_iter(focused_root.children());

        let ordered = prioritize_generation_requests(
            &requested,
            &BTreeSet::new(),
            &target_leaves,
            DVec3::Z,
            focused_root,
            None,
            6_371_000.0,
            test_elevation_bounds(),
        );

        assert_eq!(
            BTreeSet::from_iter(ordered.into_iter().take(TerrainPatch::roots().len())),
            BTreeSet::from_iter(TerrainPatch::roots()),
            "cold start must generate a publishable coarse cover before refinement"
        );
    }

    #[test]
    fn incomplete_root_cover_outranks_refinement_after_the_first_publish() {
        let focused_root = TerrainPatch::root(CubeFace::PosZ);
        let published_root = TerrainPatch::root(CubeFace::NegZ);
        let requested = BTreeSet::from_iter(
            TerrainPatch::roots()
                .into_iter()
                .chain(focused_root.children()),
        );
        let target_leaves = BTreeSet::from_iter(focused_root.children());

        let ordered = prioritize_generation_requests(
            &requested,
            &BTreeSet::from([published_root]),
            &target_leaves,
            DVec3::Z,
            focused_root,
            None,
            6_371_000.0,
            test_elevation_bounds(),
        );

        let missing_roots: BTreeSet<_> = TerrainPatch::roots()
            .into_iter()
            .filter(|root| *root != published_root)
            .collect();
        assert_eq!(
            BTreeSet::from_iter(ordered.into_iter().take(missing_roots.len())),
            missing_roots,
            "a partial root cover must not be abandoned for deep focus refinement"
        );
    }

    #[test]
    fn near_focus_refinement_outranks_far_shallow_groups() {
        // Both groups replace published parents, so both are tier 0. The near
        // group is deeper (level 3 children) and the far group is shallow
        // (level 2 children). Ordering by level before distance would spend
        // the batch on the far group; the near group is the one the camera is
        // actually looking at.
        let near_parent = TerrainPatch {
            face: CubeFace::PosZ,
            level: 2,
            tile_x: 1,
            tile_y: 1,
        };
        let far_parent = TerrainPatch {
            face: CubeFace::NegZ,
            level: 1,
            tile_x: 0,
            tile_y: 0,
        };
        let near_children = near_parent.children();
        let far_children = far_parent.children();
        let requested = BTreeSet::from_iter(near_children.into_iter().chain(far_children));
        let target_leaves = requested.clone();

        let ordered = prioritize_generation_requests(
            &requested,
            &BTreeSet::from([near_parent, far_parent]),
            &target_leaves,
            DVec3::Z,
            TerrainPatch::root(CubeFace::PosZ),
            None,
            6_371_000.0,
            test_elevation_bounds(),
        );

        assert_eq!(
            BTreeSet::from_iter(ordered.into_iter().take(4)),
            BTreeSet::from(near_children),
            "the nearest published-parent replacement must run before a far          shallower one, so the ground under the camera refines first"
        );
    }

    #[test]
    fn neighborhood_crosses_face_boundaries_without_losing_coverage() {
        let focus = TerrainPatch {
            face: CubeFace::PosZ,
            level: 2,
            tile_x: 0,
            tile_y: 0,
        };
        let neighborhood = patch_neighborhood(focus);
        assert!(neighborhood.contains(&focus));
        assert!(neighborhood.iter().any(|patch| patch.face != focus.face));
        assert!(neighborhood.len() >= 5);
    }

    #[test]
    fn interior_neighborhood_contains_all_eight_adjacent_tiles() {
        let focus = TerrainPatch {
            face: CubeFace::PosZ,
            level: 3,
            tile_x: 3,
            tile_y: 3,
        };
        let neighborhood = patch_neighborhood(focus);

        assert_eq!(neighborhood.len(), 9);
        for tile_y in 2..=4 {
            for tile_x in 2..=4 {
                assert!(neighborhood.contains(&TerrainPatch {
                    face: CubeFace::PosZ,
                    level: 3,
                    tile_x,
                    tile_y,
                }));
            }
        }
    }

    #[test]
    fn viewport_selection_rejects_terrain_outside_the_camera_frustum() {
        let radius_m = 6_371_000.0;
        let viewport = test_viewport(
            DVec3::new(0.0, 0.0, radius_m + 1_000.0),
            -DVec3::Z,
            0.5,
            0.8,
        );

        assert!(patch_intersects_viewport(
            TerrainPatch::root(CubeFace::PosZ),
            Some(&viewport),
            radius_m,
            test_elevation_bounds(),
        ));
        assert!(!patch_intersects_viewport(
            TerrainPatch::root(CubeFace::PosX),
            Some(&viewport),
            radius_m,
            test_elevation_bounds(),
        ));

        assert!(
            viewport_focus_direction(Some(&viewport), radius_m, DVec3::X)
                .abs_diff_eq(DVec3::Z, 1e-9)
        );
    }

    #[test]
    fn rectangular_frustum_rejects_circular_cone_corner_but_retains_edge_spheres() {
        let viewport = test_viewport(DVec3::ZERO, -DVec3::Z, 0.5, 0.4);

        // This point is inside the old widest-FOV circular cone but outside the
        // actual vertical viewport extent.
        assert!(!sphere_intersects_viewport_frustum(
            &viewport,
            DVec3::new(5.0, 5.0, -10.0),
            0.0,
        ));
        // A sphere touching the viewport edge remains visible after radius
        // expansion, preventing frustum-edge popping.
        assert!(sphere_intersects_viewport_frustum(
            &viewport,
            DVec3::new(0.0, 5.0, -10.0),
            1.0,
        ));
    }

    #[test]
    fn viewport_error_traversal_distributes_detail_across_the_visible_surface() {
        let radius_m = 6_371_000.0;
        let viewport = test_viewport(DVec3::Z * (radius_m + 307_000.0), -DVec3::Z, 0.65, 1.0);
        let source = BoundedTerrainSource(test_elevation_bounds());
        let (errors, culling) = projected_errors_for_viewport(
            &viewport,
            8,
            radius_m,
            CameraProjection {
                position_m: viewport.position_m,
                vertical_fov_rad: viewport.vertical_fov_rad,
                viewport_height_px: viewport.viewport_height_px,
            },
            &source,
            test_elevation_bounds(),
        );

        assert!(culling.candidates > culling.horizon_rejected + culling.frustum_rejected);

        assert!(
            errors.len() > 9,
            "viewport traversal must cover more than the previous 3x3 focus neighborhood"
        );
        assert!(
            errors.len() <= MAX_VIEWPORT_UNBALANCED_LEAVES,
            "viewport traversal must remain within the unbalanced-leaf budget"
        );
        assert!(
            errors.len() <= MAX_VIEWPORT_TARGET_LEAVES,
            "viewport traversal must remain within the leaf budget"
        );
        let selection = select_quadtree_leaves(
            &QuadtreePatchState::default(),
            &errors,
            QuadtreeSelectionConfig {
                max_level: 8,
                max_projected_error_px: SCREEN_ERROR_PX,
                max_neighbor_level_difference: 1,
                max_target_leaves: MAX_VIEWPORT_TARGET_LEAVES,
                max_requested_bytes: DEFAULT_BUDGET_BYTES,
            },
            |patch| {
                estimated_patch_bytes(
                    *patch,
                    TerrainRenderConfig::default().patch_resolution_for(*patch),
                )
            },
        );
        assert!(
            selection.target_leaves.len() <= MAX_VIEWPORT_TARGET_LEAVES,
            "balanced viewport refinement must remain within the leaf budget; got {}",
            selection.target_leaves.len()
        );
        assert!(
            selection
                .target_leaves
                .iter()
                .any(|patch| patch.level >= 3 && patch.center_direction().dot(DVec3::Z) < 0.98),
            "balanced coverage must extend away from the center camera ray"
        );
    }

    #[test]
    fn root_coverage_is_limited_to_the_viewport_with_camera_local_refinement() {
        let parent = TerrainPatch::root(CubeFace::PosZ);
        let selected: BTreeSet<_> = parent.children().into_iter().collect();
        let radius_m = 6_371_000.0;
        let viewport = test_viewport(
            DVec3::new(0.0, 0.0, radius_m + 1_000.0),
            -DVec3::Z,
            0.5,
            0.8,
        );
        let mut requested =
            root_requests_for_viewport(parent, Some(&viewport), radius_m, test_elevation_bounds());

        add_viewport_lod_group(parent.children()[0], &selected, &mut requested);

        assert_eq!(requested.iter().filter(|patch| patch.level == 0).count(), 1);
        assert!(requested.contains(&parent));
        assert!(parent
            .children()
            .into_iter()
            .all(|child| requested.contains(&child)));
    }

    #[test]
    fn cached_terrain_is_retained_until_memory_budget_requires_eviction() {
        let patch = TerrainPatch::root(CubeFace::PosZ);
        let mut streaming = TerrainStreamingResource::default();
        streaming.manager.request(patch, 1_024);
        streaming.manager.mark_ready(&patch);
        streaming.manager.mark_visible(&patch);
        streaming.manager.mark_cached(&patch);

        assert_eq!(streaming.manager.state_of(&patch), Some(PatchState::Cached));
        assert_eq!(
            streaming
                .manager
                .enforce_memory_budget_protecting(0, &BTreeSet::new()),
            vec![patch]
        );
        assert_eq!(streaming.manager.state_of(&patch), None);
        assert_eq!(streaming.manager.resident_bytes(), 0);
    }

    #[test]
    fn active_fallback_chain_survives_memory_pressure() {
        let root = TerrainPatch::root(CubeFace::PosZ);
        let child = root.children()[0];
        let mut manager = TerrainPatchManager::new();
        for patch in [root, child] {
            manager.request(patch, 1_024);
            manager.mark_ready(&patch);
            manager.mark_visible(&patch);
            manager.mark_cached(&patch);
        }

        let protected = BTreeSet::from([root, child]);
        assert!(manager
            .enforce_memory_budget_protecting(0, &protected)
            .is_empty());
        assert_eq!(manager.resident_bytes(), 2_048);
    }

    #[test]
    fn per_node_hysteresis_holds_previous_split_inside_band() {
        let root = TerrainPatch::root(CubeFace::PosZ);
        let previous: BTreeSet<_> = root.children().into_iter().collect();
        let mut errors = BTreeMap::from([(root, SCREEN_ERROR_PX * 0.9)]);

        apply_selection_hysteresis(&mut errors, &previous);

        assert!(errors[&root] > SCREEN_ERROR_PX);
    }

    #[test]
    #[cfg(feature = "dem")]
    fn papua_prelaunch_selects_and_requests_scatter_lods() {
        let radius_m = 6_371_000.0;
        let source = EarthTerrainSource::new();
        // Captured body-fixed prelaunch chase camera; presentation only. Lift
        // the captured mean-radius position to the same ~90 m AGL over the
        // Earth terrain datum, which includes the WGS-84 ellipsoid-to-mean-
        // sphere offset and the regional Papua payload height.
        let captured_camera_m =
            DVec3::new(-4797946.588391222, -880870.7070947668, 4098122.6665984397);
        let camera_direction = captured_camera_m.normalize();
        let (camera_latitude_deg, camera_longitude_deg) =
            crate::domain::services::reference_frames::body_fixed_to_terrain_lat_lon(
                camera_direction,
            );
        let camera_surface_m = source.height_m(camera_latitude_deg, camera_longitude_deg);
        let camera_position_m = camera_direction * (6_371_000.0 + camera_surface_m + 90.0);
        let mut viewport = test_viewport(
            camera_position_m,
            DVec3::new(
                -0.3447196691810858,
                0.08207760644260215,
                -0.9351104834191177,
            ),
            0.6347269740193145,
            0.7853981852531433,
        );
        viewport.right = DVec3::new(
            -0.08176481707358385,
            0.9897584388338927,
            0.11701601363069399,
        );
        viewport.up = DVec3::new(-0.9351379196254834, -0.11679680476929236, 0.334478067553325);
        let camera = CameraProjection {
            position_m: viewport.position_m,
            vertical_fov_rad: viewport.vertical_fov_rad,
            viewport_height_px: viewport.viewport_height_px,
        };
        let bounds = source.elevation_bounds_m();
        let (errors, culling) = projected_errors_for_viewport(
            &viewport,
            MAX_PATCH_LEVEL,
            radius_m,
            camera,
            &source,
            bounds,
        );
        // The prelaunch scatter fixture populates a vegetated coastal patch
        // where the Android 80 MiB cache budget saturates at LOD 12 before the
        // near-camera LOD 14 scatter cover. The unit test isolates LOD
        // selection from the device memory ceiling and uses the larger
        // diagnostic budget below; production streaming keeps its published
        // per-platform budget.
        let test_budget_bytes = DEFAULT_BUDGET_BYTES.max(512 * 1024 * 1024);
        let selection = select_quadtree_leaves(
            &QuadtreePatchState::default(),
            &errors,
            QuadtreeSelectionConfig {
                max_level: MAX_PATCH_LEVEL,
                max_projected_error_px: SCREEN_ERROR_PX,
                max_neighbor_level_difference: 1,
                max_target_leaves: MAX_VIEWPORT_TARGET_LEAVES,
                max_requested_bytes: test_budget_bytes,
            },
            |patch| {
                estimated_patch_bytes_for(
                    *patch,
                    TerrainRenderConfig::default().patch_resolution_for(*patch),
                    &source,
                )
            },
        );
        let mut requested = BTreeSet::new();
        for patch in
            selection.requested.iter().copied().filter(|patch| {
                patch_intersects_viewport(*patch, Some(&viewport), radius_m, bounds)
            })
        {
            add_viewport_lod_group(patch, &selection.requested, &mut requested);
        }
        assert!(selection.target_leaves.len() <= MAX_VIEWPORT_TARGET_LEAVES);
        let camera_direction = viewport.position_m.normalize();
        let (camera_lat, camera_lon) =
            crate::domain::services::reference_frames::body_fixed_to_terrain_lat_lon(
                camera_direction,
            );
        let reference_radius = radius_m + source.radial_datum_offset_m(camera_lat, camera_lon);
        let probe_patch = TerrainPatch::for_direction(camera_direction, 12);
        let probe_error = source.patch_geometric_error(&probe_patch);
        let probe_px = crate::domain::services::cube_sphere::projected_patch_error_px(
            &probe_patch,
            probe_error,
            reference_radius,
            camera,
        );
        assert!(
            requested.iter().any(|patch| patch.level == MAX_PATCH_LEVEL),
            "near-camera scatter must be requested, not only selected outside the frustum; \
             target_max={:?} requested_max={:?} filtered_max={:?} errors={} target={} requested={} culling={:?} \
             camera_r={} surface={} ref_r={} probe_range={} probe_px={} errors_max={:?}",
            selection.target_leaves.iter().map(|patch| patch.level).max(),
            selection.requested.iter().map(|patch| patch.level).max(),
            requested.iter().map(|patch| patch.level).max(),
            errors.len(),
            selection.target_leaves.len(),
            selection.requested.len(),
            culling,
            viewport.position_m.length(),
            camera_surface_m,
            reference_radius,
            probe_error.conservative_m(&probe_patch, reference_radius),
            probe_px,
            errors.keys().map(|patch| patch.level).max(),
        );
        let requested_bytes: u64 = requested
            .iter()
            .map(|patch| {
                estimated_patch_bytes_for(
                    *patch,
                    TerrainRenderConfig::default().patch_resolution_for(*patch),
                    &source,
                )
            })
            .sum();
        assert!(requested_bytes <= test_budget_bytes);
    }

    #[test]
    fn generated_detail_stays_selected_while_it_remains_in_the_viewport() {
        let radius_m = 6_371_000.0;
        let detail = TerrainPatch::for_direction(DVec3::Z, 2);
        let viewport = test_viewport(DVec3::Z * (radius_m + 1_000.0), -DVec3::Z, 0.8, 0.8);
        let mut generated = HashMap::new();
        generated.insert(
            detail,
            CachedTerrainGeometry {
                geometry: PatchGeometry {
                    positions: Vec::new(),
                    normals: Vec::new(),
                    uvs: Vec::new(),
                    local_uvs: Vec::new(),
                    morph_deltas: Vec::new(),
                    indices: Vec::new(),
                },
                surface: None,
                volumetric: None,
                stitch_mask: 0,
            },
        );
        let mut errors = BTreeMap::new();

        retain_visible_detail_errors(
            &mut errors,
            &BTreeSet::from([detail]),
            &generated,
            Some(&viewport),
            radius_m,
            test_elevation_bounds(),
        );

        let selection = select_quadtree_leaves(
            &QuadtreePatchState {
                ready: BTreeSet::from([detail]),
                visible: TerrainPatch::roots().into_iter().collect(),
            },
            &errors,
            QuadtreeSelectionConfig {
                max_level: MAX_PATCH_LEVEL,
                max_projected_error_px: SCREEN_ERROR_PX,
                max_neighbor_level_difference: 1,
                max_target_leaves: MAX_VIEWPORT_TARGET_LEAVES,
                max_requested_bytes: DEFAULT_BUDGET_BYTES,
            },
            |patch| {
                estimated_patch_bytes(
                    *patch,
                    TerrainRenderConfig::default().patch_resolution_for(*patch),
                )
            },
        );
        assert!(selection.target_leaves.contains(&detail));
        assert!(selection
            .target_leaves
            .iter()
            .all(|patch| !detail.is_ancestor_of(patch) || *patch == detail));
    }

    #[test]
    fn generated_detail_can_coarsen_after_leaving_the_viewport() {
        let radius_m = 6_371_000.0;
        let detail = TerrainPatch::root(CubeFace::NegZ).children()[0];
        let viewport = test_viewport(DVec3::Z * (radius_m + 1_000.0), -DVec3::Z, 0.5, 0.8);
        let mut generated = HashMap::new();
        generated.insert(
            detail,
            CachedTerrainGeometry {
                geometry: PatchGeometry {
                    positions: Vec::new(),
                    normals: Vec::new(),
                    uvs: Vec::new(),
                    local_uvs: Vec::new(),
                    morph_deltas: Vec::new(),
                    indices: Vec::new(),
                },
                surface: None,
                volumetric: None,
                stitch_mask: 0,
            },
        );
        let mut errors = BTreeMap::new();

        retain_visible_detail_errors(
            &mut errors,
            &BTreeSet::from([detail]),
            &generated,
            Some(&viewport),
            radius_m,
            test_elevation_bounds(),
        );

        assert!(errors.is_empty());
    }

    #[test]
    fn viewport_request_keeps_the_complete_sibling_group_for_progressive_lod() {
        let parent = TerrainPatch::root(CubeFace::PosZ);
        let selected: BTreeSet<_> = parent.children().into_iter().collect();
        let mut requested = BTreeSet::new();

        add_viewport_lod_group(parent.children()[0], &selected, &mut requested);

        assert!(parent
            .children()
            .into_iter()
            .all(|child| requested.contains(&child)));
        assert!(requested.contains(&parent));
    }

    #[test]
    fn viewport_roots_retain_the_focused_fallback() {
        let radius_m = 6_371_000.0;
        let viewport = test_viewport(
            DVec3::new(0.0, 0.0, radius_m + 1_000.0),
            -DVec3::Z,
            0.5,
            0.8,
        );
        let roots = root_requests_for_viewport(
            TerrainPatch::root(CubeFace::NegZ),
            Some(&viewport),
            radius_m,
            test_elevation_bounds(),
        );

        assert!(roots.contains(&TerrainPatch::root(CubeFace::PosZ)));
        assert!(roots.contains(&TerrainPatch::root(CubeFace::NegZ)));
    }

    #[test]
    fn cadence_skips_unchanged_frames_but_reacts_to_camera_or_job_changes() {
        let cadence = TerrainStreamingCadence {
            last_reconcile_at_s: 10.0,
            focus_direction: Some(DVec3::Z),
            camera_position_m: Some(DVec3::Z * 6_371_100.0),
            half_fov_rad: Some(0.5),
            max_focus_level: None,
        };

        assert!(!should_reconcile_terrain(
            &cadence,
            10.01,
            DVec3::Z,
            DVec3::Z * 6_371_100.0,
            Some(0.5),
            false,
        ));
        assert!(should_reconcile_terrain(
            &cadence,
            10.01,
            DVec3::X,
            DVec3::Z * 6_371_100.0,
            Some(0.5),
            false,
        ));
        assert!(should_reconcile_terrain(
            &cadence,
            10.01,
            DVec3::Z,
            DVec3::Z * 6_371_100.0,
            Some(0.5),
            true,
        ));
        assert!(should_reconcile_terrain(
            &cadence,
            10.05,
            DVec3::Z,
            DVec3::Z * 6_371_100.0,
            Some(0.5),
            false,
        ));
    }

    #[test]
    fn clearing_cache_releases_geometry_and_managed_residency() {
        let patch = TerrainPatch::root(CubeFace::PosZ);
        let mut streaming = TerrainStreamingResource::default();
        streaming.manager.request(patch, 1_024);
        streaming.manager.mark_ready(&patch);
        streaming.manager.mark_visible(&patch);
        streaming.generated.insert(
            patch,
            CachedTerrainGeometry {
                geometry: PatchGeometry {
                    positions: Vec::new(),
                    normals: Vec::new(),
                    uvs: Vec::new(),
                    local_uvs: Vec::new(),
                    morph_deltas: Vec::new(),
                    indices: Vec::new(),
                },
                surface: None,
                volumetric: None,
                stitch_mask: 0,
            },
        );
        streaming.published.insert(patch);

        assert_eq!(clear_terrain_cache(&mut streaming), vec![patch]);
        assert_eq!(streaming.manager.resident_bytes(), 0);
        assert_eq!(streaming.manager.resident_patch_count(), 0);
        assert!(streaming.generated.is_empty());
        assert!(streaming.published.is_empty());
    }

    #[test]
    fn smoothstep_ramps_monotonically_and_clips() {
        // Below a: 0; above b: 1; monotonic in between (the LOD-distance blend
        // depends on this so the terrain LOD never jumps backward).
        assert_eq!(smoothstep(0.0, 10.0, -5.0), 0.0);
        assert_eq!(smoothstep(0.0, 10.0, 15.0), 1.0);
        assert!((smoothstep(0.0, 10.0, 5.0) - 0.5).abs() < 1e-9);
        let mut last = 0.0;
        for i in 0..=10 {
            let s = smoothstep(0.0, 10.0, i as f64);
            assert!(s >= last - 1e-12, "must be non-decreasing");
            last = s;
        }
    }

    #[test]
    fn visible_leaves_are_already_covered_by_roots_and_requested_patches() {
        let state = QuadtreePatchState::default();
        let errors = TerrainPatch::roots()
            .into_iter()
            .map(|patch| (patch, f64::INFINITY))
            .collect();
        let selection = select_quadtree_leaves(
            &state,
            &errors,
            QuadtreeSelectionConfig {
                max_level: 1,
                max_projected_error_px: SCREEN_ERROR_PX,
                max_neighbor_level_difference: 1,
                max_target_leaves: MAX_VIEWPORT_TARGET_LEAVES,
                max_requested_bytes: DEFAULT_BUDGET_BYTES,
            },
            |patch| {
                estimated_patch_bytes(
                    *patch,
                    TerrainRenderConfig::default().patch_resolution_for(*patch),
                )
            },
        );
        let mut required: BTreeSet<_> = TerrainPatch::roots().into_iter().collect();
        required.extend(selection.requested);

        assert!(selection
            .visible_leaves
            .iter()
            .all(|patch| required.contains(patch)));
    }

    #[test]
    fn stable_patches_reuse_cached_geometry_while_new_requests_generate() {
        let mut manager = TerrainPatchManager::new();
        let patch = TerrainPatch {
            face: CubeFace::PosZ,
            level: 2,
            tile_x: 1,
            tile_y: 1,
        };
        manager.request(patch, 1);
        assert!(patch_needs_geometry(manager.state_of(&patch), false));

        manager.begin_generation(&patch);
        assert!(!patch_needs_geometry(manager.state_of(&patch), false));
        manager.mark_ready(&patch);
        manager.mark_visible(&patch);
        assert!(!patch_needs_geometry(manager.state_of(&patch), true));

        manager.mark_cached(&patch);
        assert!(!patch_needs_geometry(manager.state_of(&patch), true));
    }

    #[test]
    fn published_geometry_is_retained_when_its_stitch_pattern_changes() {
        let patch = TerrainPatch {
            face: CubeFace::PosZ,
            level: 2,
            tile_x: 1,
            tile_y: 1,
        };
        let equal_neighbor = patch.neighbor(PatchEdge::East).patch;
        let coarser_neighbor = equal_neighbor.parent().unwrap();
        let mut streaming = TerrainStreamingResource::default();
        streaming.manager.request(patch, 1);
        streaming.manager.mark_ready(&patch);
        streaming.manager.mark_visible(&patch);
        streaming.generated.insert(
            patch,
            CachedTerrainGeometry {
                geometry: PatchGeometry {
                    positions: Vec::new(),
                    normals: Vec::new(),
                    uvs: Vec::new(),
                    local_uvs: Vec::new(),
                    morph_deltas: Vec::new(),
                    indices: Vec::new(),
                },
                surface: None,
                volumetric: None,
                stitch_mask: stitch_mask(&stitch_edges_for(
                    patch,
                    &BTreeSet::from([patch, equal_neighbor]),
                )),
            },
        );
        streaming.published.insert(patch);

        let target = BTreeSet::from([patch, coarser_neighbor]);
        assert!(stale_cached_stitch_variants(&streaming, &target).is_empty());

        streaming.published.remove(&patch);
        streaming.manager.mark_cached(&patch);
        assert_eq!(
            stale_cached_stitch_variants(&streaming, &target),
            vec![patch]
        );
    }

    #[test]
    fn patch_byte_estimate_accounts_for_skirts_and_render_meshes() {
        let resolution = 33;
        let grid_vertices = u64::from(resolution) * u64::from(resolution);
        let skirt_vertices = 4 * (u64::from(resolution) - 1);

        assert!(
            estimated_patch_bytes(TerrainPatch::root(CubeFace::PosZ), resolution)
                > (grid_vertices + skirt_vertices) * DOMAIN_BYTES_PER_VERTEX,
            "the budget must include the renderer copy and index buffers"
        );
    }

    #[derive(Debug)]
    struct FlatOcean;
    impl TerrainSource for FlatOcean {
        fn height_m(&self, _: f64, _: f64) -> f64 {
            -100.0
        }
        fn elevation_bounds_m(&self) -> ElevationBounds {
            ElevationBounds::new(-100.0, -100.0)
        }
    }

    #[derive(Debug)]
    struct FlatLand;
    impl TerrainSource for FlatLand {
        fn height_m(&self, _: f64, _: f64) -> f64 {
            100.0
        }
        fn elevation_bounds_m(&self) -> ElevationBounds {
            ElevationBounds::new(100.0, 100.0)
        }
    }

    /// Full-detail sampling panics. The budget land test must classify from the
    /// overview field, because the quadtree traversal calls it for every split
    /// candidate on the render thread; sampling the authoritative surface there
    /// built erosion tiles during selection (07bdb5d device regression).
    #[derive(Debug)]
    struct OverviewSeaLevel;
    impl TerrainSource for OverviewSeaLevel {
        fn height_m(&self, _: f64, _: f64) -> f64 {
            panic!("the budget land test must not sample the full height field");
        }
        fn elevation_bounds_m(&self) -> ElevationBounds {
            ElevationBounds::new(-10.0, 10.0)
        }
        fn overview_height_m(&self, _: f64, _: f64) -> f64 {
            -10.0
        }
    }

    #[test]
    fn budget_land_test_does_not_sample_the_full_surface() {
        let patch = TerrainPatch::for_direction(DVec3::Z, VEGETATION_GROUND_COVER_MIN_PATCH_LEVEL);
        let full = estimated_patch_bytes(patch, 33);
        assert_eq!(
            estimated_patch_bytes_for(patch, 33, &OverviewSeaLevel),
            full - MAX_VEGETATION_MESH_BYTES,
            "an all-ocean patch must not reserve vegetation, and the check must stay on the overview path"
        );
    }

    #[test]
    fn ocean_patches_do_not_reserve_an_unbuildable_vegetation_mesh() {
        let patch = TerrainPatch::for_direction(DVec3::Z, VEGETATION_GROUND_COVER_MIN_PATCH_LEVEL);
        let full = estimated_patch_bytes(patch, 33);
        assert_eq!(
            estimated_patch_bytes_for(patch, 33, &FlatOcean),
            full - MAX_VEGETATION_MESH_BYTES,
            "open ocean builds no scatter and must not reserve its mesh"
        );
        assert_eq!(
            estimated_patch_bytes_for(patch, 33, &FlatLand),
            full,
            "land must keep the full conservative vegetation reservation"
        );
    }

    #[test]
    fn vegetation_budget_applies_only_to_close_range_patches() {
        let coarse = TerrainPatch::root(CubeFace::PosZ);
        let plain = TerrainPatch::for_direction(DVec3::Z, VEGETATION_IMPOSTOR_MIN_PATCH_LEVEL - 1);
        let impostor = TerrainPatch::for_direction(DVec3::Z, VEGETATION_IMPOSTOR_MIN_PATCH_LEVEL);
        let local_only = TerrainPatch::for_direction(DVec3::Z, LOCAL_SURFACE_MIN_PATCH_LEVEL);
        let full_vegetated =
            TerrainPatch::for_direction(DVec3::Z, VEGETATION_GROUND_COVER_MIN_PATCH_LEVEL);

        assert_eq!(
            estimated_patch_bytes(plain, 33),
            estimated_patch_bytes(coarse, 33) + COARSE_ALBEDO_MAP_BYTES,
            "mid-distance patches reserve only the coarse colour map"
        );
        assert_eq!(
            estimated_patch_bytes(impostor, 33),
            estimated_patch_bytes(coarse, 33)
                + COARSE_ALBEDO_MAP_BYTES
                + MAX_IMPOSTOR_VEGETATION_MESH_BYTES,
            "far-field patches reserve the coarse map and impostor vegetation mesh"
        );
        assert_eq!(
            estimated_patch_bytes(local_only, 33),
            estimated_patch_bytes(coarse, 33)
                + LOCAL_SURFACE_MAP_BYTES
                + max_river_mesh_bytes(33)
                + MAX_COARSE_VEGETATION_MESH_BYTES,
            "the tree-only gate reserves the coarse vegetation mesh"
        );
        assert_eq!(
            estimated_patch_bytes(full_vegetated, 33),
            estimated_patch_bytes(coarse, 33)
                + LOCAL_SURFACE_MAP_BYTES
                + max_river_mesh_bytes(33)
                + MAX_VEGETATION_MESH_BYTES,
            "full-density scatter reserves the vegetation mesh"
        );
    }

    #[test]
    fn coarse_vegetation_is_accounted_and_bounded_by_full_density() {
        const { assert!(MAX_COARSE_VEGETATION_MESH_BYTES > 0) };
        const { assert!(MAX_COARSE_VEGETATION_MESH_BYTES < MAX_VEGETATION_MESH_BYTES) };
        const { assert!(MAX_IMPOSTOR_VEGETATION_MESH_BYTES > 0) };
        const { assert!(MAX_IMPOSTOR_VEGETATION_MESH_BYTES < MAX_COARSE_VEGETATION_MESH_BYTES) };
        // A tree-only patch between the two gates must reserve vegetation bytes.
        let coarse_tree = TerrainPatch::for_direction(DVec3::Z, VEGETATION_MIN_PATCH_LEVEL);
        let impostor = TerrainPatch::for_direction(DVec3::Z, VEGETATION_IMPOSTOR_MIN_PATCH_LEVEL);
        let no_tree =
            TerrainPatch::for_direction(DVec3::Z, VEGETATION_IMPOSTOR_MIN_PATCH_LEVEL - 1);
        assert!(
            estimated_patch_bytes(coarse_tree, 33) > estimated_patch_bytes(impostor, 33),
            "coarse tree-only patches must reserve more than impostor patches"
        );
        assert!(
            estimated_patch_bytes(impostor, 33) > estimated_patch_bytes(no_tree, 33),
            "far-field impostor patches must reserve their vegetation mesh"
        );
    }

    #[test]
    fn generation_capacity_admits_a_bounded_parallel_batch() {
        let roots = TerrainPatch::roots().to_vec();
        let mut manager = TerrainPatchManager::new();
        for patch in &roots {
            manager.request(*patch, 1);
        }

        let generated = HashMap::new();
        let bootstrap_batch =
            generation_batch(&roots, &manager, &generated, generation_capacity(4, 0));
        assert_eq!(bootstrap_batch, roots[..4].to_vec());

        let mut generated = HashMap::new();
        let focus = TerrainPatch::root(CubeFace::PosZ);
        generated.insert(
            focus,
            CachedTerrainGeometry {
                geometry: PatchGeometry {
                    positions: Vec::new(),
                    normals: Vec::new(),
                    uvs: Vec::new(),
                    local_uvs: Vec::new(),
                    morph_deltas: Vec::new(),
                    indices: Vec::new(),
                },
                surface: None,
                volumetric: None,
                stitch_mask: 0,
            },
        );
        manager.begin_generation(&focus);
        manager.mark_ready(&focus);
        manager.mark_visible(&focus);
        let later_batch = generation_batch(&roots, &manager, &generated, generation_capacity(4, 0));
        assert_eq!(later_batch.len(), 4);
        assert!(!later_batch.contains(&focus));

        // The per-frame cap never exceeds the idle worker count.
        assert_eq!(generation_capacity(2, 0), 2);
        assert_eq!(generation_capacity(4, 4), 0);
        assert_eq!(generation_capacity(8, 6), 2);
        assert_eq!(generation_capacity(8, 3), 5);
        assert_eq!(generation_capacity(64, 0), MAX_TERRAIN_TASKS_PER_FRAME);
    }

    #[test]
    fn elevation_capacity_reserves_one_decode_when_geometry_saturates() {
        assert_eq!(elevation_capacity(8, 0, 0), MAX_ELEVATION_TILES_PER_FRAME);
        assert_eq!(elevation_capacity(8, 2, 1), MAX_ELEVATION_TILES_PER_FRAME);
        assert_eq!(elevation_capacity(8, 7, 0), 1);
        assert_eq!(elevation_capacity(8, 8, 0), 1);
        assert_eq!(elevation_capacity(8, 8, 1), 0);
        assert_eq!(elevation_capacity(1, 0, 0), 1);
        assert_eq!(elevation_capacity(0, 0, 0), 1);
    }

    #[test]
    fn horizon_culling_rejects_refined_nodes_behind_the_planetary_limb() {
        let radius_m = 6_371_000.0;
        let camera_position_m = DVec3::Z * (radius_m + 1_000.0);
        let visible = TerrainPatch::for_direction(DVec3::Z, 8);
        let hidden = TerrainPatch::for_direction(-DVec3::Z, 8);

        assert!(!patch_is_behind_horizon(
            visible,
            camera_position_m,
            radius_m,
            test_elevation_bounds(),
        ));
        assert!(patch_is_behind_horizon(
            hidden,
            camera_position_m,
            radius_m,
            test_elevation_bounds(),
        ));
    }

    #[test]
    fn source_bounds_define_streaming_geometric_error() {
        let source = BoundedTerrainSource(ElevationBounds::new(-500.0, 1_500.0));
        let error = source.patch_geometric_error(&TerrainPatch::root(CubeFace::PosX));
        assert_eq!(error.elevation_range_m, 2_000.0);
        assert_eq!(error.child_to_parent_deviation_m, 2_000.0);
    }

    #[test]
    fn stitch_edges_follow_the_balanced_neighbor_cover() {
        // One level-1 quadrant plus the four level-2 children of its neighbor.
        let face = CubeFace::PosZ;
        let mut leaves: BTreeSet<TerrainPatch> = BTreeSet::new();
        for (tile_x, tile_y) in [(0, 0), (1, 0), (0, 1)] {
            leaves.insert(TerrainPatch {
                face,
                level: 1,
                tile_x,
                tile_y,
            });
        }
        for (tile_x, tile_y) in [(2, 2), (3, 2), (2, 3), (3, 3)] {
            leaves.insert(TerrainPatch {
                face,
                level: 2,
                tile_x,
                tile_y,
            });
        }

        let patch = TerrainPatch {
            face,
            level: 2,
            tile_x: 2,
            tile_y: 2,
        };
        let edges = stitch_edges_for(patch, &leaves);
        // West and South border the coarser level-1 quadrants, so they stitch.
        assert!(edges.contains(&PatchEdge::West));
        assert!(edges.contains(&PatchEdge::South));
        // East and North border same-level siblings, which must not stitch.
        assert!(!edges.contains(&PatchEdge::East));
        assert!(!edges.contains(&PatchEdge::North));
    }

    #[test]
    fn culling_sphere_contains_both_default_source_elevation_extremes() {
        let radius_m = 6_371_000.0;
        let patch = TerrainPatch::for_direction(DVec3::new(0.3, 0.4, 1.0).normalize(), 8);
        let elevation_bounds = test_elevation_bounds();
        let (sphere_center, sphere_radius_m) =
            patch_bounding_sphere(patch, radius_m, elevation_bounds);
        let (u0, v0, u1, v1) = patch.uv_bounds();

        for direction in [
            face_uv_to_direction(patch.face, u0, v0),
            face_uv_to_direction(patch.face, u1, v0),
            face_uv_to_direction(patch.face, u0, v1),
            face_uv_to_direction(patch.face, u1, v1),
        ] {
            for elevation_m in [elevation_bounds.min_m, elevation_bounds.max_m] {
                assert!(
                    (direction * (radius_m + elevation_m)).distance(sphere_center)
                        <= sphere_radius_m + 1e-6
                );
            }
        }
    }

    #[test]
    fn volumetric_bake_gating_respects_switch_level_and_cap() {
        use crate::domain::services::cube_sphere::CubeFace;
        let patch = TerrainPatch {
            face: CubeFace::PosZ,
            level: 14,
            tile_x: 0,
            tile_y: 0,
        };
        let radius_m = 6_371_000.0;

        let disabled = VolumetricGeologySettings::default();
        if !disabled.enabled {
            assert!(volumetric_bake_for(patch, radius_m, &disabled).is_none());
        }

        let mut enabled = VolumetricGeologySettings {
            enabled: true,
            ..Default::default()
        };
        let request = volumetric_bake_for(patch, radius_m, &enabled)
            .expect("an eligible patch within the sample cap should bake");
        assert!(request.half_extent_m > 0.0);
        assert!(request.cell_m > 0.0);

        let coarse = TerrainPatch {
            level: enabled.min_level.saturating_sub(1),
            ..patch
        };
        assert!(volumetric_bake_for(coarse, radius_m, &enabled).is_none());

        enabled.max_samples = 1;
        assert!(volumetric_bake_for(patch, radius_m, &enabled).is_none());

        enabled.max_samples = 262_144;
        for mutate in [
            (|s: &mut VolumetricGeologySettings| s.cell_m = f64::NAN)
                as fn(&mut VolumetricGeologySettings),
            |s: &mut VolumetricGeologySettings| s.footprint_m = f64::INFINITY,
            |s: &mut VolumetricGeologySettings| s.vertical_range_m = f64::NAN,
            |s: &mut VolumetricGeologySettings| s.cell_m = 0.0,
        ] {
            let mut invalid = enabled.clone();
            mutate(&mut invalid);
            assert!(volumetric_bake_for(patch, radius_m, &invalid).is_none());
        }
        assert!(volumetric_bake_for(patch, f64::NAN, &enabled).is_none());
    }
}
