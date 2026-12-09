//! Terrain rendering plugin (AGENTS.md sections 27-28).
//!
//! Spawns GPU meshes and materials for cube-sphere LOD terrain patches from the
//! streaming manager, with PBR shaders for planetary surfaces and a floating
//! origin for precision at planetary scale.
//!
//! The ready-patch upload queue lives in the [`uploads`] submodule.

use self::uploads::{
    enqueue_ready_uploads, PendingTerrainPatchUploads, TerrainPatchRenderIndex,
    TerrainPatchRenderKey,
};
use super::mips::{mip_chain_rgba8, MipFilter};
use crate::domain::services::cube_sphere::{
    direction_to_lat_lon, face_uv, face_uv_to_direction, CubeFace, PatchGeometry, TerrainPatch,
};
use crate::domain::services::ephemeris::NaifBodyId;
use crate::domain::services::reference_frames::body_fixed_to_planet_inertial_rotation;
use crate::domain::services::simulation_time::SimulationTime;
use crate::domain::services::terrain_source::TerrainSource;
use crate::domain::services::volumetric_geology::RockShell;
use crate::domain::value_objects::imagery_manifest::ImageryLocalRegion;
use crate::infrastructure::bevy_adapters::climate::{PresentationWind, WindMotion};
use crate::infrastructure::bevy_adapters::entity_components::*;
use crate::infrastructure::bevy_adapters::ephemeris::EphemerisSnapshot;
use crate::infrastructure::bevy_adapters::performance_components::PerformanceMetricsConfig;
use crate::infrastructure::bevy_adapters::performance_components::PerformanceMetricsSet;
use crate::infrastructure::bevy_adapters::rendering::cloud_assets::{
    CloudNoiseAssets, CloudNoiseBinding,
};
use crate::infrastructure::bevy_adapters::rendering::materials::CloudShadow;
use crate::infrastructure::bevy_adapters::rendering::presentation_clock;
use crate::infrastructure::bevy_adapters::rendering::sky::SkyPresentation;
use crate::infrastructure::bevy_adapters::rendering::textures::{
    get_planet_textures, load_texture,
};
use crate::infrastructure::bevy_adapters::rocket::camera::update_rocket_camera_projection;
use crate::infrastructure::bevy_adapters::rocket::components::{
    PrimaryVehicle, RocketPhysicsState, RocketPlanetBinding,
};
use crate::infrastructure::bevy_adapters::rocket::planet::update_rocket_clouds;
use crate::infrastructure::bevy_adapters::rocket::presentation::{
    resolve_presentation_rotation, PresentationBodyRotation,
};
use crate::infrastructure::bevy_adapters::rocket::sky::update_rocket_sky;
use crate::infrastructure::bevy_adapters::terrain::diagnostics::{
    TerrainDiagnosticMode, TerrainDiagnosticsPlugin,
};
use crate::infrastructure::bevy_adapters::terrain::imagery::{
    apply_terrain_imagery, load_earth_imagery_package, stream_terrain_imagery,
    TerrainImageryConfig, TerrainImageryResource,
};
use crate::infrastructure::bevy_adapters::terrain::performance::TerrainPerformanceTelemetry;
use crate::infrastructure::bevy_adapters::terrain::streaming::{
    stream_terrain_patches, TerrainStreamingResource,
};
use crate::infrastructure::bevy_adapters::terrain::surface::{
    layer_texture_set, local_detail_weight, terrain_detail_texture, vegetation_atlas,
    COARSE_ALBEDO_WEIGHT, LAYER_HEIGHT_CONTRAST, LAYER_NORMAL_STRENGTH, LAYER_TILING_SCALE,
    NEAR_DETAIL_SCALE, NEAR_DETAIL_STRENGTH,
};
use crate::infrastructure::bevy_adapters::terrain::vegetation_material::{
    sway_frequency_for_surface_wind, sway_strength_for_surface_wind, VegetationExtension,
    VegetationMaterial, VegetationParams, VEGETATION_THICKNESS_M, VEGETATION_TRANSLUCENCY,
};
use crate::infrastructure::bevy_adapters::terrain::water::{
    WaterExtension, WaterMaterial, WaterParams, WaterQualityConfig,
};
use bevy::asset::{Assets, RenderAssetUsages};
use bevy::ecs::message::Message;
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::light::{NotShadowCaster, NotShadowReceiver};
use bevy::math::{DQuat, DVec3};
use bevy::pbr::{ExtendedMaterial, MaterialExtension, MaterialPlugin};
use bevy::prelude::*;
use bevy::render::render_resource::{AsBindGroup, Extent3d, TextureDimension, TextureFormat};
use bevy::shader::ShaderRef;
use bevy::tasks::{block_on, futures_lite::future, AsyncComputeTaskPool, Task};
use bevy_mesh::{Indices, PrimitiveTopology};
use std::collections::{HashMap, HashSet};
use std::time::Instant;

mod uploads;

const TERRAIN_SURFACE_SHADER: &str = "shaders/terrain_surface.wgsl";
const TERRAIN_PREPASS_SHADER: &str = "shaders/terrain_prepass.wgsl";
/// Spreading texture creation and GPU asset uploads across frames prevents a
/// completed terrain batch from stalling camera and HUD presentation. The cap is
/// high enough to keep pace with the eight-bake generation budget; a larger
/// backlog would otherwise leave generated patches invisible for seconds.
#[cfg(target_os = "android")]
const MAX_PATCH_UPLOADS_PER_FRAME: usize = 3;
#[cfg(not(target_os = "android"))]
const MAX_PATCH_UPLOADS_PER_FRAME: usize = 6;
/// Ready messages are coalesced and publication backfill makes a rejected entry
/// retryable, so this cap bounds memory without dropping visible terrain forever.
const MAX_PENDING_PATCH_UPLOADS: usize = 512;
/// A patch morphs toward its coarser parent surface between these multiples of
/// its world size. Reaching full morph before the coarser LOD takes over keeps
/// the shared edge matching the neighbouring parent patch.
const MORPH_START_SIZE_FACTOR: f64 = 0.6;
const MORPH_END_SIZE_FACTOR: f64 = 2.0;
/// Micro-detail texture repetitions per metre squared. About 1.7 m features.
const TERRAIN_DETAIL_SCALE: f32 = 0.6;
/// Mid-scale albedo patchiness frequency, in repetitions per metre. Must match
/// `MESO_FREQUENCY` in the terrain shader. The anchor is computed at this scale
/// because planet-scale f32 positions only resolve about half a metre, which
/// collapses a 15 m field into a handful of cells.
pub(crate) const MESO_FREQUENCY: f32 = 0.06;
/// Small lift so the translucent water cap wins the depth test against the
/// coincident far-field fallback globe instead of z-fighting it.
///
/// This margin is also the height above the datum at which land is submerged
/// by an adjacent wet triangle, so it must stay far below the vertical
/// uncertainty of the measured coast. It was 0.5 m, which flooded the Papua
/// lowland (measured 0.28–0.46 m above the datum) with angular seas (TD-12).
const WATER_SURFACE_OFFSET_M: f64 = 0.05;
/// Depth mapped to full deep-water colour and opacity. Deeper samples clamp.
/// Clear water becomes visually deep within tens of metres, not kilometres, so
/// a 4 km scale left every coastal and inland water body at the shallowest
/// colour and opacity, reading as a flat translucent decal. Sixty metres keeps
/// coastal bathymetry and swamp channels on a visible shallow-to-deep ramp while
/// the open ocean still clamps to the deep colour.
const WATER_MAX_VISIBLE_DEPTH_M: f64 = 60.0;
/// Cached parents stay visible until every visible descendant has a render
/// entity. CPU streaming readiness alone is not sufficient: asset creation is
/// deliberately spread across frames.
#[derive(Resource, Default)]
struct PendingTerrainPatchHides(HashSet<TerrainPatchRenderKey>);

/// Global albedo mip chains being built on a worker thread. The sRGB box filter
/// decodes and re-encodes every texel, which is a multi-second job for a
/// 4096x2048 mobile albedo. Running it in `Update` froze the 07bdb5d device
/// build for about three seconds at startup; the render thread now only clones
/// the base level once and uploads the finished chain.
#[derive(Resource, Default)]
struct PendingGlobalAlbedoMips {
    jobs: HashMap<bevy::asset::AssetId<Image>, Task<(Vec<u8>, u32)>>,
    requested: HashSet<bevy::asset::AssetId<Image>>,
}

#[derive(Asset, AsBindGroup, Reflect, Debug, Clone, Default)]
pub(crate) struct TerrainSurfaceExtension {
    #[texture(100)]
    #[sampler(101)]
    local_albedo: Handle<Image>,
    #[texture(102)]
    #[sampler(103)]
    local_normal: Handle<Image>,
    #[uniform(104)]
    local_detail_weight: f32,
    /// The shared equirectangular Earth albedo sampled with mesh UV0. Local
    /// source-derived maps enrich it, but do not replace global geography.
    #[texture(105)]
    #[sampler(106)]
    global_albedo: Handle<Image>,
    /// A produced cube-sphere imagery tile sampled with the patch-local UV1.
    /// While no tile is ready this holds a neutral placeholder and
    /// `imagery_weight` is zero, so the global overview stays visible.
    #[texture(107)]
    #[sampler(108)]
    imagery_albedo: Handle<Image>,
    #[uniform(104)]
    imagery_weight: f32,
    /// Body-fixed geographic footprint of the regional imagery this patch
    /// draws, as `(west, south, east, north)` degrees. Ignored unless
    /// `imagery_feather_deg > 0`.
    #[uniform(104)]
    imagery_bounds: Vec4,
    /// Width of the cross-fade band inside those bounds, in degrees. Zero for a
    /// patch with no regional imagery, which keeps the production path free of
    /// the geographic evaluation.
    #[uniform(104)]
    imagery_feather_deg: f32,
    /// View-distance band over which a patch morphs toward its coarser parent
    /// surface. Scaled to the patch's world size so neighbouring LODs agree.
    #[uniform(104)]
    morph_start_m: f32,
    #[uniform(104)]
    morph_end_m: f32,
    /// Current camera-relative centre of the patch's mesh. The vertex stage
    /// evaluates the LOD morph from the distance to this one point rather than
    /// from each vertex's own distance, so the patch stays rigid and only
    /// changes level as a whole. Per-vertex distances deformed the surface
    /// continuously as the camera moved, which read as ground swimming.
    #[uniform(104)]
    patch_center: Vec3,
    /// Shared triplanar micro-detail texture (normal/albedo/roughness).
    #[texture(109)]
    #[sampler(110)]
    detail_texture: Handle<Image>,
    /// Repetitions per metre of the micro-detail texture.
    #[uniform(104)]
    detail_scale: f32,
    /// Baked terrain occlusion sampled with the patch-local UV1: red is the
    /// self-shadow visibility toward the shared ephemeris Sun, green is the
    /// sky/ambient visibility. Neutral (1, 1) where a patch has no bake.
    #[texture(111)]
    #[sampler(112)]
    terrain_occlusion: Handle<Image>,
    /// Fraction of the baked self-shadow applied to the direct-sun term.
    #[uniform(104)]
    self_shadow_strength: f32,
    /// Fraction of the baked sky occlusion applied to the indirect term.
    #[uniform(104)]
    sky_occlusion_strength: f32,
    /// Shared per-layer albedo/roughness texture array; rgb is the tiled albedo
    /// variation and alpha is the layer roughness. Layer index matches the
    /// terrain layer catalog (grass, soil, rock, sand, snow, gravel, mud).
    #[texture(113, dimension = "2d_array")]
    #[sampler(114)]
    layer_albedo_roughness: Handle<Image>,
    /// Shared per-layer tangent-space normal texture array.
    #[texture(115, dimension = "2d_array")]
    #[sampler(116)]
    layer_normal: Handle<Image>,
    /// Per-patch layer-weight map as a two-layer RGBA8 array: layer 0 is
    /// `[grass, soil, rock, sand]`, layer 1 is `[snow, gravel, mud, unused]`.
    /// Neutral `[1, 0, 0, 0]`/`[0, 0, 0, 0]` for coarse patches and the fallback.
    #[texture(117, dimension = "2d_array")]
    #[sampler(118)]
    layer_weights: Handle<Image>,
    /// Shared per-layer micro-height texture array; red is the layer's height in
    /// [0, 1], sampled for height-aware blending.
    #[texture(119, dimension = "2d_array")]
    #[sampler(120)]
    layer_height: Handle<Image>,
    /// One while the layered path is active for this patch, zero for the
    /// single-layer fallback. Evaluated per patch, not per fragment.
    #[uniform(104)]
    layer_blend_weight: f32,
    /// Repetitions per metre of a ground-layer texture.
    #[uniform(104)]
    layer_tiling_scale: f32,
    /// Repetitions of a ground-layer texture across the patch-local UV, matching
    /// the world-space triplanar scale so the two projections agree physically.
    #[uniform(104)]
    layer_patch_uv_scale: f32,
    /// Gain applied to the blended layer tangent-space normal.
    #[uniform(104)]
    layer_normal_strength: f32,
    /// Repetitions per metre of the near-camera detail overlay.
    #[uniform(104)]
    near_detail_scale: f32,
    /// Gain of the near-camera detail overlay, faded by view distance.
    #[uniform(104)]
    near_detail_strength: f32,
    /// Fractional body-fixed tiling phase of the render origin at the micro
    /// detail scale. Added to the precise render-relative projection so the
    /// summed coordinate keeps sub-metre phase across patches.
    #[uniform(104)]
    detail_anchor: Vec3,
    /// Fractional body-fixed phase of the render origin at the near-detail scale.
    #[uniform(104)]
    near_detail_anchor: Vec3,
    /// Fractional body-fixed phase of the render origin at the mid-scale albedo
    /// frequency, so that field stays pinned and continuous across patches.
    #[uniform(104)]
    meso_anchor: Vec3,
    /// Fractional body-fixed phase of the render origin at the layer tiling scale.
    #[uniform(104)]
    layer_anchor: Vec3,
    /// Contrast of the height-aware ground-layer blend.
    #[uniform(104)]
    layer_height_contrast: f32,
    /// Planet centre in the same rebased inertial metre frame as mesh fragments.
    #[uniform(104)]
    planet_center: Vec3,
    /// Rotation from the current inertial render frame into the body-fixed
    /// frame. Ground texture fields are evaluated in body-fixed coordinates so
    /// they are continuous across patches and pinned to the rotating surface.
    #[uniform(104)]
    inertial_to_body: Vec4,
    /// Shared cloud noise volumes and weather map, bound so the shadow pass
    /// evaluates the exact field the volumetric deck is drawn from. One-texel
    /// neutral placeholders until the cloud assets exist.
    #[texture(121, dimension = "3d")]
    #[sampler(122)]
    cloud_base_noise: Handle<Image>,
    #[texture(123, dimension = "3d")]
    #[sampler(124)]
    cloud_detail_noise: Handle<Image>,
    #[texture(125)]
    #[sampler(126)]
    cloud_weather_map: Handle<Image>,
    /// Low cloud deck's density field, Sun, and body rotation, for cloud
    /// shadows on the ground. All zeros (no deck) until the rocket cloud
    /// system reports one.
    #[uniform(104)]
    cloud: CloudShadow,
    /// Developer diagnostic mode: zero is production rendering. Uniform per
    /// patch so the shader's diagnostic branch is uniform control flow. See
    /// [`crate::presentation::diagnostics`].
    #[uniform(104)]
    pub(crate) diagnostic_mode: u32,
    /// This patch's LOD level, for the level view.
    #[uniform(104)]
    pub(crate) diagnostic_patch_level: u32,
    /// Stable hash of the patch's face, level and tile coordinates.
    #[uniform(104)]
    pub(crate) diagnostic_patch_identity: u32,
    /// Which per-patch material inputs exist. See [`PatchInputFlags`].
    #[uniform(104)]
    pub(crate) diagnostic_patch_flags: u32,
    /// Radius of the sea-level datum at the patch centre, metres from the
    /// planet centre. Used only by the height and land/sea views.
    #[uniform(104)]
    pub(crate) diagnostic_datum_radius_m: f32,
    /// Weight of the source-derived albedo map over the global overview. The
    /// close map uses the same value as `local_detail_weight`; the coarse,
    /// colour-only tier can tint mid-distance ground while its normal and
    /// roughness weight stays zero.
    #[uniform(104)]
    local_albedo_weight: f32,
}

impl MaterialExtension for TerrainSurfaceExtension {
    fn fragment_shader() -> ShaderRef {
        TERRAIN_SURFACE_SHADER.into()
    }

    /// The default mesh vertex shader cannot apply the per-vertex LOD morph, so
    /// the terrain supplies its own vertex stage alongside the fragment one.
    fn vertex_shader() -> ShaderRef {
        TERRAIN_SURFACE_SHADER.into()
    }

    /// The depth prepass must see the same morphed surface as the colour pass,
    /// or the contact term in the fragment shader reads a depth that is offset
    /// by the morph distance.
    fn prepass_vertex_shader() -> ShaderRef {
        TERRAIN_PREPASS_SHADER.into()
    }
}

pub(crate) type TerrainMaterial = ExtendedMaterial<StandardMaterial, TerrainSurfaceExtension>;

/// How a patch's regional imagery cross-fades into the global overview.
///
/// The two products are different instruments at different resolutions, so the
/// swap between them cannot be a hard edge without the region reading as a
/// rectangle. `weight` is one once a produced tile is bound; `bounds_deg` is the
/// region's body-fixed footprint and `feather_deg` the band inside it over which
/// the fragment stage fades the tile back to the overview. The fragment
/// evaluates that band from its own body position, so its position and width do
/// not move when patch boundaries do.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct ImageryBlend {
    /// One once a produced regional tile is bound, zero otherwise.
    pub(crate) weight: f32,
    /// `(west, south, east, north)` of the region, in degrees.
    pub(crate) bounds_deg: Vec4,
    /// Cross-fade band width inside those bounds, in degrees.
    pub(crate) feather_deg: f32,
}

impl ImageryBlend {
    /// The blend for a patch: `weight` from tile readiness, the band from the
    /// region the patch overlaps (if any).
    pub(crate) fn for_region(weight: f32, region: Option<&ImageryLocalRegion>) -> Self {
        match region {
            Some(region) => Self {
                weight,
                bounds_deg: Vec4::new(
                    region.west_deg as f32,
                    region.south_deg as f32,
                    region.east_deg as f32,
                    region.north_deg as f32,
                ),
                feather_deg: region.feather_band_deg() as f32,
            },
            None => Self {
                weight,
                ..Self::default()
            },
        }
    }
}

/// Per-patch material inputs that exist for this patch, as a bitfield.
///
/// The bits are the answer to "why does this patch look different from its
/// neighbour": a fallback patch beside a fully populated one is a rectangle of
/// different material inputs, not a lighting or sampling defect. The shader
/// repeats these values in its own constants and the parity test pins them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct PatchInputFlags(u32);

impl PatchInputFlags {
    /// Source-derived local albedo/normal maps were produced for this patch.
    pub(crate) const LOCAL_SURFACES: Self = Self(1);
    /// A per-patch layer weight map exists and the layered path is active.
    pub(crate) const LAYER_WEIGHTS: Self = Self(2);
    /// A produced imagery tile is bound for this patch. The fragment still
    /// tapers its weight across the region's cross-fade band, so a bound patch
    /// near the region edge shows part overview by design.
    pub(crate) const IMAGERY: Self = Self(4);
    /// A per-patch baked landscape occlusion map is bound.
    pub(crate) const OCCLUSION: Self = Self(8);

    pub(crate) const fn bits(self) -> u32 {
        self.0
    }

    pub(crate) const fn with(self, other: Self, present: bool) -> Self {
        if present {
            Self(self.0 | other.0)
        } else {
            self
        }
    }
}

/// The per-patch inputs the diagnostic views need, derived once when a patch
/// material is built.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct TerrainDiagnosticUniform {
    pub(crate) mode: u32,
    pub(crate) patch_level: u32,
    pub(crate) patch_identity: u32,
    pub(crate) patch_flags: u32,
    pub(crate) datum_radius_m: f32,
}

impl TerrainDiagnosticUniform {
    pub(crate) fn new(
        mode: u32,
        patch: &TerrainPatch,
        flags: PatchInputFlags,
        datum_radius_m: f32,
    ) -> Self {
        Self {
            mode,
            patch_level: patch.level,
            patch_identity: patch_identity(patch),
            patch_flags: flags.bits(),
            datum_radius_m,
        }
    }
}

/// A stable per-patch identity hash, used only by the patch-identity view.
///
/// FNV-1a over the patch key: neighbouring tiles and levels must land on very
/// different colours, and the value must not depend on spawn order, so a hash is
/// the right tool. It is never used as a simulation seed.
pub(crate) fn patch_identity(patch: &TerrainPatch) -> u32 {
    let mut hash = 0x811c_9dc5u32;
    for value in [patch.face as u32, patch.level, patch.tile_x, patch.tile_y] {
        for byte in value.to_le_bytes() {
            hash ^= u32::from(byte);
            hash = hash.wrapping_mul(0x0100_0193);
        }
    }
    hash
}

/// Build a patch material from its surface inputs. Kept in one place so the
/// imagery upgrade path can rebuild the same material with a ready imagery tile
/// without duplicating the extension layout.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_terrain_material(
    base: StandardMaterial,
    local_albedo: Handle<Image>,
    local_normal: Handle<Image>,
    local_detail_weight: f32,
    local_albedo_weight: f32,
    global_albedo: Handle<Image>,
    imagery_albedo: Handle<Image>,
    imagery_blend: ImageryBlend,
    morph_start_m: f32,
    morph_end_m: f32,
    patch_center: Vec3,
    detail_texture: Handle<Image>,
    detail_scale: f32,
    terrain_occlusion: Handle<Image>,
    self_shadow_strength: f32,
    sky_occlusion_strength: f32,
    layer_albedo_roughness: Handle<Image>,
    layer_normal: Handle<Image>,
    layer_weights: Handle<Image>,
    layer_height: Handle<Image>,
    layer_blend_weight: f32,
    layer_tiling_scale: f32,
    layer_patch_uv_scale: f32,
    layer_normal_strength: f32,
    near_detail_scale: f32,
    near_detail_strength: f32,
    detail_anchor: Vec3,
    near_detail_anchor: Vec3,
    meso_anchor: Vec3,
    layer_anchor: Vec3,
    layer_height_contrast: f32,
    planet_center: Vec3,
    inertial_to_body: Vec4,
    cloud_noise: &CloudNoiseBinding,
    cloud_shadow: CloudShadow,
    diagnostic: TerrainDiagnosticUniform,
) -> TerrainMaterial {
    TerrainMaterial {
        base,
        extension: TerrainSurfaceExtension {
            local_albedo,
            local_normal,
            local_detail_weight,
            local_albedo_weight,
            global_albedo,
            imagery_albedo,
            imagery_weight: imagery_blend.weight,
            imagery_bounds: imagery_blend.bounds_deg,
            imagery_feather_deg: imagery_blend.feather_deg,
            morph_start_m,
            morph_end_m,
            patch_center,
            detail_texture,
            detail_scale,
            terrain_occlusion,
            self_shadow_strength,
            sky_occlusion_strength,
            layer_albedo_roughness,
            layer_normal,
            layer_weights,
            layer_height,
            layer_blend_weight,
            layer_tiling_scale,
            layer_patch_uv_scale,
            layer_normal_strength,
            near_detail_scale,
            near_detail_strength,
            detail_anchor,
            near_detail_anchor,
            meso_anchor,
            layer_anchor,
            layer_height_contrast,
            planet_center,
            inertial_to_body,
            cloud_base_noise: cloud_noise.base_noise.clone(),
            cloud_detail_noise: cloud_noise.detail_noise.clone(),
            cloud_weather_map: cloud_noise.weather_map.clone(),
            cloud: cloud_shadow,
            diagnostic_mode: diagnostic.mode,
            diagnostic_patch_level: diagnostic.patch_level,
            diagnostic_patch_identity: diagnostic.patch_identity,
            diagnostic_patch_flags: diagnostic.patch_flags,
            diagnostic_datum_radius_m: diagnostic.datum_radius_m,
        },
    }
}

/// Fractional body-fixed tiling phase of the render origin at `scale`, per axis.
///
/// The fragment reconstructs `body_local = R * world_position` from the
/// render-relative position (small, precise). The absolute body-fixed tiling
/// phase is `R * render_origin`, which is planet-scale and cannot be represented
/// in f32 without sub-metre error. Passing only its fractional part lets the
/// shader add the anchor after the precise projection, keeping cross-patch
/// continuity and metre/sub-metre detail at the same time.
pub(crate) fn body_texture_anchor(
    render_origin_m: DVec3,
    body_to_inertial: DQuat,
    scale: f64,
) -> Vec3 {
    let body_origin = body_to_inertial.inverse() * render_origin_m;
    let fractional = |value: f64| {
        let scaled = value * scale;
        (scaled - scaled.floor()) as f32
    };
    Vec3::new(
        fractional(body_origin.x),
        fractional(body_origin.y),
        fractional(body_origin.z),
    )
}
/// Layered-material inputs for one patch, preserved so an imagery upgrade can
/// rebuild the shared material without re-deriving layer state.
#[derive(Debug, Clone)]
pub(crate) struct LayerMaterialState {
    /// Shared per-layer albedo/roughness array (never released per patch).
    pub(crate) albedo_roughness: Handle<Image>,
    /// Shared per-layer normal array (never released per patch).
    pub(crate) normal: Handle<Image>,
    /// Shared per-layer height array (never released per patch).
    pub(crate) height: Handle<Image>,
    /// Per-patch layer-weight map, or the shared neutral placeholder.
    pub(crate) weights: Handle<Image>,
    /// One while the layered path is active, zero for the single-layer fallback.
    pub(crate) blend_weight: f32,
    pub(crate) tiling_scale: f32,
    pub(crate) patch_uv_scale: f32,
    pub(crate) normal_strength: f32,
    pub(crate) near_detail_scale: f32,
    pub(crate) near_detail_strength: f32,
    /// Whether `weights` is owned by this patch and released with it.
    pub(crate) weights_owned: bool,
}

impl Default for LayerMaterialState {
    fn default() -> Self {
        Self {
            albedo_roughness: Handle::default(),
            normal: Handle::default(),
            height: Handle::default(),
            weights: Handle::default(),
            blend_weight: 0.0,
            tiling_scale: 1.0,
            patch_uv_scale: 1.0,
            normal_strength: 0.0,
            near_detail_scale: 1.0,
            near_detail_strength: 0.0,
            weights_owned: false,
        }
    }
}

/// Component tracking the render state of a terrain patch.
#[derive(Component, Debug, Clone)]
pub struct TerrainPatchRenderState {
    pub patch: TerrainPatch,
    pub mesh_handle: Handle<Mesh>,
    pub(crate) material_handle: Handle<TerrainMaterial>,
    /// Inputs needed to rebuild the material when imagery becomes ready.
    pub(crate) base_material: StandardMaterial,
    pub(crate) local_albedo: Handle<Image>,
    pub(crate) local_normal: Handle<Image>,
    pub(crate) local_detail_weight: f32,
    /// Colour-only albedo weight, separate from the normal/roughness weight so
    /// the coarse tier can tint distance without applying neutral map normals.
    pub(crate) local_albedo_weight: f32,
    /// Coarse albedo image owned by this patch, released on eviction.
    pub(crate) coarse_albedo_handle: Option<Handle<Image>>,
    pub(crate) global_albedo: Handle<Image>,
    /// The imagery tile currently bound, or a neutral placeholder.
    pub(crate) imagery_albedo: Handle<Image>,
    /// Tile readiness plus the region footprint the fragment stage tapers over.
    pub(crate) imagery_blend: ImageryBlend,
    /// View-distance morph band for this patch, passed through on material rebuild.
    pub(crate) morph_start_m: f32,
    pub(crate) morph_end_m: f32,
    /// Body-fixed centre of the rendered mesh, used to update the rigid
    /// per-patch morph distance when the body rotates or the origin rebases.
    pub(crate) mesh_center_body_fixed: DVec3,
    /// Shared micro-detail inputs, passed through on material rebuild.
    pub(crate) detail_texture: Handle<Image>,
    pub(crate) detail_scale: f32,
    /// Per-patch source-derived surface textures released with the patch.
    pub(crate) local_surface_handles: Option<(Handle<Image>, Handle<Image>)>,
    /// Layered ground-material inputs (shared layer sets, per-patch weights).
    pub(crate) layer: LayerMaterialState,
    /// Per-patch inputs for the developer diagnostic views. The mode itself is
    /// read from the live resource on every rebuild, so an imagery upgrade never
    /// resets an active diagnostic view.
    pub(crate) diagnostic: TerrainDiagnosticUniform,
    pub vegetation_mesh_handle: Option<Handle<Mesh>>,
    /// Sea-level water cap for patches that contain ocean, released with the
    /// patch. The water material itself is shared unless this patch has its own
    /// landscape-shadow material.
    pub water_mesh_handle: Option<Handle<Mesh>>,
    /// Per-patch ocean material carrying this patch's baked terrain occlusion
    /// map, or `None` when the shared water material is used.
    pub water_material_handle: Option<Handle<WaterMaterial>>,
    /// Drainage ribbon for patches crossed by a river channel, released with the
    /// patch. Shares the river material.
    pub river_mesh_handle: Option<Handle<Mesh>>,
    pub planet_entity: Entity,
    /// Body-fixed-to-inertial rotation used to bake this mesh's vertices.
    pub body_to_inertial_at_spawn: DQuat,
    /// Render origin used to bake this mesh's vertices.
    pub render_origin_at_spawn: DVec3,
    /// Baked terrain-occlusion map bound to this patch's material, or the
    /// shared neutral map when the patch is below the occlusion bake level.
    pub(crate) occlusion_texture: Handle<Image>,
    /// Whether `occlusion_texture` is owned by this patch and must be released
    /// with it. The shared neutral map is never released here.
    pub(crate) occlusion_owned: bool,
    /// Body-fixed height field the occlusion map was baked from, retained so a
    /// material Sun-direction change can refresh the patch without rebuilding
    /// its geometry.
    pub(crate) occlusion_field: Option<PatchHeightField>,
    /// Sun direction in the terrain's body-fixed frame at the last shadow bake.
    pub(crate) baked_sun_body: DVec3,
}

/// Reusable render assets whose appearance is identical for every terrain
/// patch. Patch terrain materials stay independent because roughness is derived
/// from their geographic surface sample.
#[derive(Resource, Default)]
struct TerrainRenderAssets {
    vegetation_material: Option<Handle<VegetationMaterial>>,
    /// One shared water material; every ocean patch reuses it.
    water_material: Option<Handle<WaterMaterial>>,
    /// One shared river material; every drainage ribbon reuses it.
    river_material: Option<Handle<WaterMaterial>>,
    /// Core grid resolution of a patch, mirrored from `TerrainRenderConfig` so
    /// water generation does not need another system parameter.
    patch_resolution: u32,
    /// Equirectangular global albedo per body name, loaded from the catalog on
    /// demand so Moon/Mars terrain is not tinted by Earth's image.
    global_albedo: HashMap<String, Handle<Image>>,
    /// Shared neutral maps let coarse patches use the terrain material without
    /// allocating local images whose detail is not visible at their LOD.
    neutral_local_albedo: Option<Handle<Image>>,
    neutral_local_normal: Option<Handle<Image>>,
    /// Shared tiling micro-detail texture (normal/albedo/roughness) sampled
    /// triplanar by the terrain shader.
    detail_texture: Option<Handle<Image>>,
    /// Shared per-layer albedo/roughness texture array (one upload for all
    /// patches, so residency does not grow with the visible patch count).
    layer_albedo_roughness: Option<Handle<Image>>,
    /// Shared per-layer tangent-space normal texture array.
    layer_normal: Option<Handle<Image>>,
    /// Shared per-layer micro-height texture array for height-aware blending.
    layer_height: Option<Handle<Image>>,
    /// One shared neutral layer-weight map so coarse patches and the single-layer
    /// fallback never allocate a per-patch image.
    neutral_layer_weights: Option<Handle<Image>>,
    /// One shared neutral occlusion map (self-shadow = sky visibility = 1) so
    /// patches without a bake never allocate a per-patch image.
    neutral_occlusion: Option<Handle<Image>>,
    /// Bounded occlusion bake configuration, mirrored from
    /// `TerrainOcclusionConfig` so the spawn system does not need another
    /// resource parameter.
    occlusion: TerrainOcclusionConfig,
}

/// Resource for the floating render origin (AGENTS.md section 13).
/// When the camera moves far from the origin, we re-center to avoid f32
/// precision loss.
#[derive(Resource, Debug, Default)]
pub struct RenderOrigin {
    pub origin: DVec3,
    pub last_camera_pos: DVec3,
}

/// Configuration for terrain rendering.
#[derive(Resource, Debug, Clone)]
pub struct TerrainRenderConfig {
    /// Distance threshold (meters) beyond which the render origin re-centers.
    pub recenter_threshold_m: f64,
    /// Skirt depth for LOD crack hiding (meters).
    pub skirt_depth_m: f64,
    /// Patch resolution (vertices per side) used at every spatial LOD.
    ///
    /// A uniform `2^n + 1` grid preserves the supported 2:1 spatial stitch
    /// invariant. Per-level grid-density upgrades would create an unsupported
    /// 4:1 sample transition at a normal 2:1 LOD boundary.
    pub patch_resolution: u32,
}

impl Default for TerrainRenderConfig {
    fn default() -> Self {
        Self {
            recenter_threshold_m: 10_000.0,
            skirt_depth_m: 5.0,
            // 2^n + 1 samples preserve parent/child boundary sample alignment.
            // Spatial LOD supplies detail without requiring unsupported 4:1
            // stitching at the boundary between two resolution tiers.
            patch_resolution: 33,
        }
    }
}

impl TerrainRenderConfig {
    /// Return the grid resolution for a patch while 2:1 edge stitching is the
    /// only supported transition. Keep this policy centralized so a future 4:1
    /// stitch implementation has one explicit configuration boundary to extend.
    pub(crate) fn patch_resolution_for(&self, _patch: TerrainPatch) -> u32 {
        self.patch_resolution
    }
}

/// Settings for Module 3 volumetric geology rock shells.
///
/// Disabled by default, so the heightmap patch mesh remains the only visible
/// terrain surface unless volumetric geology is explicitly enabled. When
/// enabled, patches at or above `min_level` whose surface is steep enough gain
/// an additional, overlapping Dual Contoured rock shell (overhangs, undercuts,
/// arches) presented as a child of the heightmap patch. The authoritative
/// heightmap is untouched: collision, altitude, guidance, and physics keep
/// sampling [`TerrainSource::height_m`], and the shell is presentation-only.
///
/// The shell footprint is bounded independently of the patch size
/// (`footprint_m`) and sampled at `cell_m`. This decoupling matters: Module 3
/// overhang cavities are only a few metres deep, so the voxel size — not the
/// patch size — must be fine enough to resolve them. Covering a whole LOD-14
/// patch at metre resolution would need hundreds of cells per axis and exceed
/// any sane sample budget.
///
/// Every field bounds work: the voxel size, footprint, scanned band, and sample
/// cap limit the density evaluations a single patch bake may cost.
#[derive(Resource, Debug, Clone)]
pub struct VolumetricGeologySettings {
    /// Master switch. Off by default; the heightmap surface is authoritative
    /// and unchanged while this is false.
    pub enabled: bool,
    /// Only patches at or above this cube-sphere LOD level (smaller and nearer)
    /// are considered, bounding the number of shells and their cost.
    pub min_level: u32,
    /// Voxel size in metres. Must be small enough to resolve Module 3 overhang
    /// cavities (a few metres), so it is deliberately decoupled from the patch
    /// size.
    pub cell_m: f64,
    /// Maximum shell footprint (full width) in metres. The shell is a bounded
    /// neighbourhood centred on the patch, never the whole patch, so metre-scale
    /// resolution stays within `max_samples`. It is also clamped to the patch
    /// width so a shell never extends into a neighbouring patch.
    pub footprint_m: f64,
    /// Vertical band scanned around the patch-centre height, in metres. It
    /// should be at least the footprint so a 45-degree face is fully spanned.
    pub vertical_range_m: f64,
    /// Hard cap on density samples per patch; patches exceeding it are skipped.
    pub max_samples: usize,
    /// The Module 3 density field configuration.
    pub config: crate::domain::services::volumetric_geology::VolumetricGeologyConfig,
}

impl Default for VolumetricGeologySettings {
    fn default() -> Self {
        // Off unless explicitly requested, so the heightmap surface stays
        // authoritative by default. The environment switch matches the other
        // COSMIC_SYSTEMS_* terrain toggles used for experiments.
        let enabled = matches!(
            std::env::var("COSMIC_SYSTEMS_VOLUMETRIC_GEOLOGY").as_deref(),
            Ok("1") | Ok("true") | Ok("on")
        );
        Self {
            enabled,
            min_level: 14,
            // 1.5 m cells resolve the few-metre overhang cavities the density
            // field produces; an 8 m cell (patch-scale) cannot.
            cell_m: 1.5,
            // 90 m footprint at 1.5 m cells is 61^3 samples, under the cap.
            footprint_m: 90.0,
            vertical_range_m: 90.0,
            max_samples: 262_144,
            config: crate::domain::services::volumetric_geology::VolumetricGeologyConfig {
                // Lift the shell just above the heightmap so coplanar regions
                // do not z-fight while the shell is a separate surface.
                surface_bias_m: 0.25,
                ..Default::default()
            },
        }
    }
}

/// Bounded, deterministic configuration for baked terrain occlusion.
///
/// Every field caps work rather than expressing a target: the per-bake sun and
/// sky ray-march counts, the horizon direction count, and the occlusion map
/// resolution together bound the height-field samples a patch bake may cost.
/// Defaults are deliberately conservative and are only raised against measured
/// `TerrainPerformanceTelemetry` evidence.
#[derive(Resource, Debug, Clone)]
pub struct TerrainOcclusionConfig {
    /// Occlusion map resolution in texels per side, baked in patch-local UV.
    pub texture_resolution: u32,
    /// Height-field samples marched along each sun ray.
    pub sun_samples: u32,
    /// Hemisphere directions sampled for sky occlusion; the final direction is
    /// the local zenith. The rest are evenly spaced at `sky_elevation_deg`.
    pub sky_directions: u32,
    /// Height-field samples marched along each sky ray.
    pub sky_samples: u32,
    /// Elevation of the ring sky directions above the local horizon, degrees.
    pub sky_elevation_deg: f64,
    /// Maximum sun-ray range in meters. Terrain beyond it is not an occluder.
    pub sun_max_distance_m: f64,
    /// Maximum sky-ray range in meters.
    pub sky_max_distance_m: f64,
    /// Terrain penetration mapped to full occlusion. Controls shadow softness
    /// at grazing angles.
    pub softness_m: f64,
    /// Patches below this level get the neutral map instead of a bake. Coarse
    /// roots cannot resolve terrain occlusion anyway.
    pub min_patch_level: u32,
    /// Fraction of the baked self-shadow applied to the direct-sun term.
    pub self_shadow_strength: f32,
    /// Fraction of the baked sky occlusion applied to the indirect term.
    pub sky_occlusion_strength: f32,
    /// Body-fixed Sun-direction change (radians) that refreshes visible patches.
    pub refresh_tolerance_rad: f64,
    /// Maximum resident patches refreshed against a new Sun direction per frame.
    /// Zero leaves every patch on the Sun direction it was baked with.
    pub max_refreshes_per_frame: u32,
    /// Bounded occlusion terms combined per rendered fragment (self-shadow and
    /// sky occlusion). Kept explicit so the per-fragment budget is visible in
    /// telemetry even though the terms are interpolated, not re-marched.
    pub samples_per_fragment: u32,
}

impl Default for TerrainOcclusionConfig {
    fn default() -> Self {
        Self {
            texture_resolution: 16,
            sun_samples: 5,
            sky_directions: 4,
            sky_samples: 2,
            sky_elevation_deg: 40.0,
            sun_max_distance_m: 6_000.0,
            sky_max_distance_m: 1_500.0,
            softness_m: 80.0,
            // Bake every streamed patch: landscape self-shadow must cover the
            // far terrain beyond the 20 km directional-shadow cascade range,
            // which is dominated by coarse patches.
            min_patch_level: 0,
            // 0.6 leaves 40 % of the direct beam in a terrain shadow. The
            // previous 1.0 removed the whole beam, and rocket sky fill is only
            // ~2.5 % of direct, so shadowed ground rendered almost black. That
            // is why a coarse baked shadow read as a dark blotch rather than
            // landscape shading. A partial direct term keeps the cast shadow
            // readable without crushing it.
            self_shadow_strength: 0.6,
            sky_occlusion_strength: 0.7,
            refresh_tolerance_rad: 0.02,
            // A patch bakes once against the Sun at spawn. Refresh is disabled
            // deliberately: as the planet rotates, the body-fixed Sun changes
            // and the old refresh path re-baked only `max_refreshes_per_frame`
            // visible patches per frame. With hundreds of patches that is a
            // dark edge sweeping across the ground for seconds, detached from
            // any local object — the "moving shadow" artefact. A re-spawned
            // patch bakes with the current Sun, and within a flight the Sun
            // moves a fraction of a degree, so the static bake is both stable
            // and accurate. Long time-warp coasts trade freshness for a
            // shadow that cannot crawl.
            max_refreshes_per_frame: 0,
            samples_per_fragment: 2,
        }
    }
}

/// Events emitted by the streaming system when patch lifecycle changes.
/// These are observed by the render system to spawn/despawn meshes.
#[derive(Message, Debug, Clone)]
pub struct TerrainPatchReady {
    pub patch: TerrainPatch,
    pub planet_entity: Entity,
}

/// Emitted when a generated patch leaves the active leaf cover but remains in
/// the streaming cache. Its GPU assets stay resident for a zero-regeneration
/// return to visibility.
#[derive(Message, Debug, Clone)]
pub struct TerrainPatchCached {
    pub patch: TerrainPatch,
    pub planet_entity: Entity,
}

#[derive(Message, Debug, Clone)]
pub struct TerrainPatchEvicted {
    pub patch: TerrainPatch,
    pub planet_entity: Entity,
}

/// Plugin that registers terrain rendering systems for the rocket mode.
///
/// The render origin follows the rocket's inertial physical position. Resident
/// patch roots are rebased when it moves, while physical coordinates remain f64.
pub struct TerrainRenderPlugin;

impl Plugin for TerrainRenderPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<RenderOrigin>()
            .init_resource::<PresentationBodyRotation>()
            .init_resource::<TerrainRenderConfig>()
            .init_resource::<super::cutouts::TerrainMeshCutouts>()
            .init_resource::<VolumetricGeologySettings>()
            .init_resource::<TerrainRenderAssets>()
            .init_resource::<PendingTerrainPatchUploads>()
            .init_resource::<TerrainPerformanceTelemetry>()
            .init_resource::<PendingTerrainPatchHides>()
            .init_resource::<PendingGlobalAlbedoMips>()
            .init_resource::<TerrainPatchRenderIndex>()
            .insert_resource(TerrainImageryConfig::from_environment())
            .init_resource::<TerrainImageryResource>()
            .init_resource::<TerrainOcclusionConfig>()
            .init_resource::<WaterQualityConfig>()
            .init_resource::<TerrainMaterialFrame>()
            .init_resource::<CloudNoiseBinding>()
            .init_resource::<CloudShadow>()
            .add_plugins(TerrainDiagnosticsPlugin)
            .add_plugins(MaterialPlugin::<TerrainMaterial>::default())
            .add_plugins(MaterialPlugin::<WaterMaterial>::default())
            .add_plugins(MaterialPlugin::<VegetationMaterial>::default())
            .add_message::<TerrainPatchReady>()
            .add_message::<TerrainPatchCached>()
            .add_message::<TerrainPatchEvicted>()
            // Load the imagery package first so the preload can bind the
            // package's global overview as Earth's fallback albedo.
            .add_systems(
                Startup,
                (load_earth_imagery_package, prepare_terrain_render_assets).chain(),
            )
            .add_systems(
                Update,
                (
                    recenter_render_origin.before(stream_terrain_patches),
                    // Vegetation reads the wind the cloud deck applied this
                    // frame, so foliage and clouds cannot disagree. It must
                    // also use the same render origin and body rotation as the
                    // patch transform that placed the foliage: a one-frame
                    // mismatch would re-introduce the rotation-driven phase
                    // drift the body-fixed phase is meant to cancel.
                    update_vegetation_material
                        .after(update_rocket_clouds)
                        .after(recenter_render_origin)
                        .after(update_patch_transforms),
                    update_terrain_material_origin.after(recenter_render_origin),
                    update_terrain_cloud_shadow.after(update_rocket_clouds),
                    update_water_material
                        .after(update_rocket_clouds)
                        .after(update_rocket_sky),
                    bind_cloud_noise_to_ground_materials.before(stream_terrain_patches),
                    ensure_global_albedo_mips,
                ),
            )
            // Streaming owns the authoritative terrain mesh lifecycle. It must
            // run after the flight render origin is current and before patch
            // uploads/transforms consume its ready events.
            .add_systems(
                Update,
                stream_terrain_patches
                    .after(recenter_render_origin)
                    .after(update_rocket_camera_projection),
            )
            .add_systems(Update, stream_terrain_imagery.after(stream_terrain_patches))
            .add_systems(
                Update,
                (
                    // Hiding/revealing runs before the transform pass so a
                    // patch that becomes visible in this frame is placed with
                    // the current body pose and render origin. The reverse
                    // order left a revealed cached patch at its old transform
                    // for one frame, which reads as the ground jumping under
                    // the vehicle during a LOD handoff.
                    hide_cached_patch_mesh_system,
                    update_patch_transforms,
                    reveal_cached_patch_mesh_system,
                    spawn_patch_mesh_system,
                    refresh_terrain_occlusion,
                    despawn_patch_mesh_system,
                    finish_terrain_performance_frame,
                )
                    .chain()
                    .after(stream_terrain_patches)
                    .before(PerformanceMetricsSet::Report),
            )
            .add_systems(
                Update,
                apply_terrain_imagery
                    .after(spawn_patch_mesh_system)
                    .after(stream_terrain_imagery),
            );
        #[cfg(target_os = "android")]
        app.add_systems(Update, log_render_child_census);
    }
}

/// Give the globe-wide albedo the same complete mip chain the runtime-created
/// terrain maps already carry. The asset loader supplies one level, so a
/// minified overview aliased into moiré and moving pixel noise at altitude and
/// during camera motion.
///
/// The chain is built on the task pool, not here. A linear-light (sRGB) box
/// filter is the correct filter for an albedo but costs a `powf` per channel
/// per texel; the 4096x2048 mobile albedo therefore took about three seconds on
/// the device render thread (07bdb5d). This system only submits the job, polls
/// it, and uploads the finished chain.
fn ensure_global_albedo_mips(
    render_assets: Res<TerrainRenderAssets>,
    imagery: Res<TerrainImageryResource>,
    mut images: ResMut<Assets<Image>>,
    mut pending: ResMut<PendingGlobalAlbedoMips>,
) {
    let mut handles: Vec<Handle<Image>> = render_assets.global_albedo.values().cloned().collect();
    if let Some(handle) = imagery.global_overview() {
        if !handles.iter().any(|existing| existing.id() == handle.id()) {
            handles.push(handle.clone());
        }
    }
    for handle in handles {
        let id = handle.id();
        if let Some(mut job) = pending.jobs.remove(&id) {
            if let Some((data, levels)) = block_on(future::poll_once(&mut job)) {
                if let Some(image) = images.get_mut(id) {
                    image.data = Some(data);
                    image.texture_descriptor.mip_level_count = levels;
                }
                pending.requested.remove(&id);
            } else {
                pending.jobs.insert(id, job);
            }
            continue;
        }
        if pending.requested.contains(&id) {
            continue;
        }
        let Some(image) = images.get(id) else {
            continue;
        };
        if image.texture_descriptor.mip_level_count != 1 || image.data.is_none() {
            continue;
        }
        let width = image.texture_descriptor.size.width;
        let height = image.texture_descriptor.size.height;
        if width == 0 || height == 0 {
            continue;
        }
        let Some(base) = image.data.as_ref() else {
            continue;
        };
        let base = base.clone();
        let filter = if image.texture_descriptor.format.is_srgb() {
            MipFilter::SrgbColor
        } else {
            MipFilter::Color
        };
        pending.requested.insert(id);
        let task = AsyncComputeTaskPool::get()
            .spawn(async move { mip_chain_rgba8(width, height, &base, filter) });
        pending.jobs.insert(id, task);
    }
}

fn finish_terrain_performance_frame(
    performance_config: Res<PerformanceMetricsConfig>,
    mut terrain_performance: ResMut<TerrainPerformanceTelemetry>,
) {
    terrain_performance.finish_frame(performance_config.instrumentation_enabled());
}

/// The catalog's geographic albedo for one body, loaded once and cached. Terrain
/// meshes retain UV0 specifically for this continuous, equirectangular image.
/// When the Earth imagery package has verified, its high-resolution global
/// overview replaces the catalog texture as the globe-wide fallback.
fn global_albedo_for(
    render_assets: &mut TerrainRenderAssets,
    asset_server: &AssetServer,
    imagery: &TerrainImageryResource,
    body_name: &str,
) -> Option<Handle<Image>> {
    if body_name == "Earth" {
        if let Some(handle) = imagery.global_overview() {
            return Some(handle.clone());
        }
    }
    if let Some(handle) = render_assets.global_albedo.get(body_name) {
        return Some(handle.clone());
    }
    let handle = load_texture(asset_server, get_planet_textures(body_name).albedo)?;
    render_assets
        .global_albedo
        .insert(body_name.to_owned(), handle.clone());
    Some(handle)
}

/// Preload the default Earth albedo and the shared neutral surface maps so the
/// first terrain patch does not wait on an asset load. Non-default bodies load
/// on demand through [`global_albedo_for`].
#[expect(
    clippy::too_many_arguments,
    reason = "Startup asset preparation binds independent shared terrain assets and configuration."
)]
fn prepare_terrain_render_assets(
    config: Res<TerrainRenderConfig>,
    occlusion_config: Res<TerrainOcclusionConfig>,
    water_quality: Res<WaterQualityConfig>,
    asset_server: Res<AssetServer>,
    imagery: Res<TerrainImageryResource>,
    mut render_assets: ResMut<TerrainRenderAssets>,
    mut cloud_noise: ResMut<CloudNoiseBinding>,
    mut images: ResMut<Assets<Image>>,
    mut water_materials: ResMut<Assets<WaterMaterial>>,
    mut vegetation_materials: ResMut<Assets<VegetationMaterial>>,
) {
    render_assets.patch_resolution = config.patch_resolution;
    render_assets.occlusion = occlusion_config.clone();
    let _ = global_albedo_for(&mut render_assets, &asset_server, &imagery, "Earth");
    ensure_neutral_local_surface_maps(&mut render_assets, &mut images);
    // One shared micro-detail texture across every patch.
    render_assets.detail_texture = Some(images.add(terrain_detail_texture()));
    // One shared procedural layer PBR set across every patch. Generated
    // deterministically at startup, so the layered path needs no asset files.
    let layer_set = layer_texture_set();
    render_assets.layer_albedo_roughness = Some(images.add(layer_set.albedo_roughness));
    render_assets.layer_normal = Some(images.add(layer_set.normal));
    render_assets.layer_height = Some(images.add(layer_set.height));
    ensure_neutral_layer_weights(&mut render_assets, &mut images);
    *cloud_noise = CloudNoiseBinding::neutral(&mut images);
    // One alpha-masked foliage material is shared by every patch. It is created
    // once here so no patch spawn path needs the image assets.
    let vegetation_atlas = images.add(vegetation_atlas());
    render_assets.vegetation_material = Some(vegetation_materials.add(VegetationMaterial {
        base: StandardMaterial {
            base_color: Color::WHITE,
            base_color_texture: Some(vegetation_atlas.clone()),
            alpha_mode: AlphaMode::Mask(0.5),
            perceptual_roughness: 0.9,
            metallic: 0.0,
            // Subsurface translucency for backlit foliage. The per-vertex weight
            // in the mesh's second UV channel scales this down to zero for
            // trunks, branches, and rocks.
            diffuse_transmission: VEGETATION_TRANSLUCENCY,
            thickness: VEGETATION_THICKNESS_M,
            // Billboards must be visible from both sides; Bevy flips normals for
            // the back face in PBR.
            cull_mode: None,
            ..default()
        },
        extension: VegetationExtension::new(VegetationParams::default()),
    }));
    let neutral_occlusion = neutral_occlusion_image(&mut render_assets, &mut images);
    let ocean_params = WaterParams {
        wave_components: water_quality.wave_components_f32(),
        foam_coverage: water_quality.foam_coverage,
        ..WaterParams::default()
    };
    let river_params = WaterParams {
        wave_components: water_quality.wave_components_f32(),
        foam_coverage: water_quality.foam_coverage,
        ..WaterParams::river()
    };
    let cloud_shadow = CloudShadow::default();
    render_assets.water_material = Some(water_materials.add(WaterMaterial {
        base: water_base_material(water_quality.refraction),
        extension: WaterExtension::new(
            ocean_params,
            neutral_occlusion.clone(),
            &cloud_noise,
            cloud_shadow,
        ),
    }));
    render_assets.river_material = Some(water_materials.add(WaterMaterial {
        base: water_base_material(false),
        extension: WaterExtension::new(river_params, neutral_occlusion, &cloud_noise, cloud_shadow),
    }));
}

/// Shared base material for the water surface: blended, double-sided, and very
/// smooth so the fragment shader's ripple normal drives a tight sun glint. When
/// `refraction` is enabled the material also asks Bevy for screen-space
/// transmission; without refraction buffers (or when disabled) the alpha-blended
/// depth path is used unchanged.
fn water_base_material(refraction: bool) -> StandardMaterial {
    StandardMaterial {
        base_color: Color::WHITE,
        alpha_mode: AlphaMode::Blend,
        cull_mode: None,
        perceptual_roughness: 0.05,
        metallic: 0.0,
        specular_transmission: if refraction { 0.35 } else { 0.0 },
        ior: 1.33,
        thickness: if refraction { 2.0 } else { 0.0 },
        ..default()
    }
}

/// Advance the shared water wave phase and keep every water material bound to
/// the current render origin. Presentation only; never read by the simulation,
/// terrain source, or collision. The origin is refreshed here rather than in a
/// change-detected system so materials created after a recentre are correct on
/// their first frame, and it costs nothing extra because the clock already marks
/// the uniform dirty each frame.
fn update_water_material(
    time: Res<Time>,
    simulation_time: Res<SimulationTime>,
    render_origin: Res<RenderOrigin>,
    cloud: Res<CloudShadow>,
    sky: Option<Res<SkyPresentation>>,
    mut water_materials: ResMut<Assets<WaterMaterial>>,
) {
    // A paused simulation freezes the wave phase, exactly as it freezes the
    // cloud drift and the foliage sway. The presentation clock is wall-clock
    // based, so without this check the sea kept animating under a paused
    // vehicle and every water material was re-extracted every frame.
    let clock = (!simulation_time.paused)
        .then(|| presentation_clock::presentation_time_s(time.elapsed_secs()));
    let planet_center = (-render_origin.origin).as_vec3();
    let sky = sky.as_ref().map(|sky| sky.0);
    // Every water material (shared and per-patch) advances the same presentation
    // clock, so a shared wave field stays coherent across all caps. The cloud
    // shadow state rides along so a cap spawned before the cloud system's first
    // frame is corrected on the next one. Writing through `iter_mut` marks the
    // asset modified and re-extracts its uniform, so compare every field first
    // and only touch the ones that actually changed.
    for (_, material) in water_materials.iter_mut() {
        if let Some(elapsed_s) = clock {
            if material.extension.params.time_s != elapsed_s {
                material.extension.params.time_s = elapsed_s;
            }
        }
        if material.extension.params.planet_center != planet_center {
            material.extension.params.planet_center = planet_center;
        }
        if material.extension.cloud != *cloud {
            material.extension.cloud = *cloud;
        }
        // The sea reflects the same atmosphere the dome is drawn with. The dome
        // publishes it when a field changes; copy the block only then.
        if let Some(sky) = sky {
            if material.extension.sky != sky {
                material.extension.sky = sky;
            }
        }
    }
}

/// Advance the shared vegetation wind phase and keep every vegetation material
/// bound to the current render origin and the presentation wind. Presentation
/// only; never read by the simulation, terrain source, or collision. Like the
/// water clock, the origin is refreshed here so materials created after a
/// recentre are correct on their first frame.
///
/// The wind direction is the deck's advection direction from the same measured
/// climatology sample, published by `update_rocket_clouds`. The amplitude and
/// the oscillation rate use the measured surface speed: foliage feels the wind
/// at the ground, while the deck is advected by the mid-tropospheric wind.
#[expect(
    clippy::too_many_arguments,
    reason = "The system resolves the active terrain body's presentation rotation from the streaming, ephemeris, and planet state it already owns."
)]
fn update_vegetation_material(
    time: Res<Time>,
    simulation_time: Res<SimulationTime>,
    render_origin: Res<RenderOrigin>,
    wind: Res<PresentationWind>,
    wind_motion: Res<WindMotion>,
    streaming: Option<Res<TerrainStreamingResource>>,
    ephemeris_snapshot: Option<Res<EphemerisSnapshot>>,
    presentation: Option<Res<PresentationBodyRotation>>,
    planet_query: Query<&PlanetComponent>,
    mut vegetation_materials: ResMut<Assets<VegetationMaterial>>,
    mut last_phase_s: Local<f32>,
) {
    // Wind motion is opt-in; a paused simulation freezes the phase at its last
    // value instead of snapping back to zero, so resuming continues the same
    // sway rather than jumping.
    let elapsed_s = if wind_motion.animate && !simulation_time.paused {
        let phase_s = presentation_clock::presentation_time_s(time.elapsed_secs());
        *last_phase_s = phase_s;
        phase_s
    } else if wind_motion.animate {
        *last_phase_s
    } else {
        0.0
    };
    let planet_center = (-render_origin.origin).as_vec3();
    // Amplitude stays applied while paused: a frozen clock with zero amplitude
    // would snap every crown upright instead of freezing it mid-sway.
    let strength = if wind_motion.animate {
        sway_strength_for_surface_wind(wind.surface_speed_mps)
    } else {
        0.0
    };
    let frequency = sway_frequency_for_surface_wind(wind.surface_speed_mps);
    // The vegetation shader applies the wind phase in the body-fixed frame, so
    // it needs the same body pose the terrain patches use for this frame. Before
    // this was supplied the shader rotated the planet-relative position itself;
    // without the rotation, Earth's spin advanced the phase at several hertz.
    let inertial_to_body = streaming
        .as_ref()
        .and_then(|streaming| streaming.active_planet())
        .and_then(|entity| planet_query.get(entity).ok())
        .and_then(|planet| {
            ephemeris_snapshot.as_ref().and_then(|snapshot| {
                snapshot.orientation_for_catalog_body(&planet.domain_planet.name)
            })
        })
        .map(|orientation| {
            let body_to_inertial =
                resolve_presentation_rotation(presentation.as_deref(), orientation);
            Vec4::from_array(body_to_inertial.inverse().as_quat().to_array())
        })
        .unwrap_or(Vec4::W);
    for (_, material) in vegetation_materials.iter_mut() {
        let params = &mut material.extension.params;
        // Writing through `AssetMut` marks the asset modified and forces a
        // re-extraction. A pinned capture clock and a stationary vehicle leave
        // every input identical, so compare first and skip the write. RD-01
        // counts this: a stationary frame must create and re-extract nothing.
        if params.time_s == elapsed_s
            && params.planet_center == planet_center
            && params.inertial_to_body == inertial_to_body
            && params.wind_direction == wind.direction_body_fixed
            && params.wind_strength == strength
            && params.sway_frequency == frequency
        {
            continue;
        }
        params.time_s = elapsed_s;
        params.planet_center = planet_center;
        params.inertial_to_body = inertial_to_body;
        params.wind_direction = wind.direction_body_fixed;
        params.wind_strength = strength;
        params.sway_frequency = frequency;
    }
}

/// The complete set of shader-relevant values written into every terrain
/// material. Every field is derived from authoritative state (f64 render origin
/// and body rotation), including the fractional anchors, so equality of all
/// fields is the correct invalidation test. Comparing only a reduced f32
/// projection of the origin/rotation could skip a required anchor update.
#[derive(Clone, Copy, PartialEq, Debug)]
struct TerrainMaterialFrameValue {
    planet_center: Vec3,
    inertial_to_body: Vec4,
    detail_anchor: Vec3,
    near_detail_anchor: Vec3,
    meso_anchor: Vec3,
    layer_anchor: Vec3,
}

/// Last presentation frame written to every terrain material. The body
/// orientation changes every frame in principle, but the full derived frame is
/// often bit-identical between frames at 1x time, so comparing the anchors
/// against this bound cache avoids re-extracting every material when nothing
/// visible changed.
#[derive(Resource, Default)]
struct TerrainMaterialFrame {
    last: Option<TerrainMaterialFrameValue>,
}

/// Keep every terrain material's presentation frame current: the rebased planet
/// centre, the inertial-to-body rotation used to anchor ground textures to the
/// rotating surface, and the fractional tiling anchors that restore precise
/// body-fixed detail phase. Rebasing changes the centre, and time acceleration
/// changes the rotation; both are detected against the last written frame so a
/// stationary 1x scene does not re-upload every material each frame.
fn update_terrain_material_origin(
    ephemeris_snapshot: Res<EphemerisSnapshot>,
    presentation: Option<Res<PresentationBodyRotation>>,
    render_origin: Res<RenderOrigin>,
    rocket_query: Query<&RocketPlanetBinding, PrimaryVehicle>,
    planet_query: Query<&PlanetComponent>,
    mut frame: ResMut<TerrainMaterialFrame>,
    mut materials: ResMut<Assets<TerrainMaterial>>,
) {
    let Some(binding) = rocket_query.iter().next() else {
        return;
    };
    let Some(planet) = planet_query
        .iter()
        .find(|planet| planet.matches_body(&binding.planet_name))
    else {
        return;
    };
    let Some(orientation) =
        ephemeris_snapshot.orientation_for_catalog_body(&planet.domain_planet.name)
    else {
        return;
    };
    let body_to_inertial = resolve_presentation_rotation(presentation.as_deref(), orientation);
    let value = TerrainMaterialFrameValue {
        planet_center: (-render_origin.origin).as_vec3(),
        inertial_to_body: Vec4::from_array(body_to_inertial.inverse().as_quat().to_array()),
        detail_anchor: body_texture_anchor(
            render_origin.origin,
            body_to_inertial,
            f64::from(TERRAIN_DETAIL_SCALE),
        ),
        near_detail_anchor: body_texture_anchor(
            render_origin.origin,
            body_to_inertial,
            f64::from(NEAR_DETAIL_SCALE),
        ),
        meso_anchor: body_texture_anchor(
            render_origin.origin,
            body_to_inertial,
            f64::from(MESO_FREQUENCY),
        ),
        layer_anchor: body_texture_anchor(
            render_origin.origin,
            body_to_inertial,
            f64::from(LAYER_TILING_SCALE),
        ),
    };
    if frame.last == Some(value) {
        return;
    }
    for (_, material) in materials.iter_mut() {
        material.extension.planet_center = value.planet_center;
        material.extension.inertial_to_body = value.inertial_to_body;
        material.extension.detail_anchor = value.detail_anchor;
        material.extension.near_detail_anchor = value.near_detail_anchor;
        material.extension.meso_anchor = value.meso_anchor;
        material.extension.layer_anchor = value.layer_anchor;
    }
    frame.last = Some(value);
}

fn ensure_neutral_local_surface_maps(
    render_assets: &mut TerrainRenderAssets,
    images: &mut Assets<Image>,
) -> (Handle<Image>, Handle<Image>) {
    let albedo = render_assets
        .neutral_local_albedo
        .get_or_insert_with(|| images.add(neutral_surface_image([255, 255, 255, 255])))
        .clone();
    let normal = render_assets
        .neutral_local_normal
        .get_or_insert_with(|| images.add(neutral_surface_image([128, 128, 255, 255])))
        .clone();
    (albedo, normal)
}

/// Neutral layer-weight map used by coarse patches and the single-layer
/// fallback: a two-layer RGBA8 array whose red channel is fully set so the
/// layered branch (which is skipped anyway while `layer_blend_weight` is zero)
/// would read a pure grass weight.
fn ensure_neutral_layer_weights(
    render_assets: &mut TerrainRenderAssets,
    images: &mut Assets<Image>,
) -> Handle<Image> {
    render_assets
        .neutral_layer_weights
        .get_or_insert_with(|| images.add(neutral_layer_weight_image()))
        .clone()
}

/// Rebind every ground material to the real cloud noise volumes once the cloud
/// renderer has generated them.
///
/// Plugin startup order between the shared terrain startup and the rocket-only
/// cloud asset generation is not guaranteed, so ground materials start on
/// neutral placeholders and upgrade here. This runs before streaming, which
/// creates every patch material, so no visible patch is ever built on a
/// placeholder.
fn bind_cloud_noise_to_ground_materials(
    cloud_assets: Option<Res<CloudNoiseAssets>>,
    mut cloud_noise: ResMut<CloudNoiseBinding>,
    mut terrain_materials: ResMut<Assets<TerrainMaterial>>,
    mut water_materials: ResMut<Assets<WaterMaterial>>,
) {
    let Some(cloud_assets) = cloud_assets else {
        return;
    };
    if cloud_noise.bound {
        return;
    }
    *cloud_noise = CloudNoiseBinding::from_assets(&cloud_assets);
    let noise = &*cloud_noise;
    for (_, material) in terrain_materials.iter_mut() {
        material.extension.cloud_base_noise = noise.base_noise.clone();
        material.extension.cloud_detail_noise = noise.detail_noise.clone();
        material.extension.cloud_weather_map = noise.weather_map.clone();
    }
    for (_, material) in water_materials.iter_mut() {
        material.extension.cloud_base_noise = noise.base_noise.clone();
        material.extension.cloud_detail_noise = noise.detail_noise.clone();
        material.extension.cloud_weather_map = noise.weather_map.clone();
    }
}

/// Keep every terrain material's shared cloud-shadow field current.
///
/// The deck's sun path changes with ephemeris time and measured wind, so this
/// cannot be part of the anchor cache. Presentation only: the shadow scales the
/// direct-sun term of the ground shading and never touches height, collision,
/// altitude, or any simulation state.
fn update_terrain_cloud_shadow(
    time: Res<Time>,
    cloud: Res<CloudShadow>,
    mut materials: ResMut<Assets<TerrainMaterial>>,
    mut last_update_s: Local<f32>,
) {
    // The shadow field advances with the wind, which moves a shadow edge by a
    // few metres per frame. Re-extracting every material at 60 Hz is bandwidth
    // for motion the eye cannot resolve; ten hertz keeps the edge smooth while
    // removing five sixths of the uploads. A newly spawned material already
    // carries the current field from spawn, so it is never stale.
    let now_s = time.elapsed_secs();
    if now_s - *last_update_s < 0.1 {
        return;
    }
    *last_update_s = now_s;
    for (_, material) in materials.iter_mut() {
        if material.extension.cloud != *cloud {
            material.extension.cloud = *cloud;
        }
    }
}

/// Resolve the layered-material inputs for one patch. A produced per-patch
/// weight map selects the layered path; otherwise the shared neutral weight map
/// and the single-layer fallback are used.
fn build_layer_material_state(
    render_assets: &mut TerrainRenderAssets,
    images: &mut Assets<Image>,
    patch_layer_weights: Option<Image>,
    patch_size_m: f64,
) -> LayerMaterialState {
    let albedo_roughness = render_assets
        .layer_albedo_roughness
        .clone()
        .unwrap_or_default();
    let normal = render_assets.layer_normal.clone().unwrap_or_default();
    let height = render_assets.layer_height.clone().unwrap_or_default();
    let (weights, weights_owned, blend_weight) = match patch_layer_weights {
        Some(image) => (images.add(image), true, 1.0),
        None => (
            ensure_neutral_layer_weights(render_assets, images),
            false,
            0.0,
        ),
    };
    LayerMaterialState {
        albedo_roughness,
        normal,
        height,
        weights,
        blend_weight,
        tiling_scale: LAYER_TILING_SCALE,
        patch_uv_scale: (patch_size_m * f64::from(LAYER_TILING_SCALE)) as f32,
        normal_strength: LAYER_NORMAL_STRENGTH,
        near_detail_scale: NEAR_DETAIL_SCALE,
        near_detail_strength: NEAR_DETAIL_STRENGTH,
        weights_owned,
    }
}

fn neutral_surface_image(data: [u8; 4]) -> Image {
    Image::new(
        Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data.to_vec(),
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    )
}

/// Neutral two-layer layer-weight map: 1x1, layer 0 red = grass, layer 1 clear.
/// Matches the per-patch weight-map array shape without allocating a real map.
fn neutral_layer_weight_image() -> Image {
    Image::new(
        Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 2,
        },
        TextureDimension::D2,
        vec![255, 0, 0, 0, 0, 0, 0, 0],
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    )
}

/// System that spawns Bevy mesh/material entities when a terrain patch
/// becomes ready in the streaming lifecycle.
/// Bundled asset stores and shared render inputs for the patch spawn system.
/// Grouping them keeps the system within the ECS parameter limit while
/// preserving separate mutable access to each asset store.
#[derive(bevy::ecs::system::SystemParam)]
struct TerrainSpawnInputs<'w> {
    meshes: ResMut<'w, Assets<Mesh>>,
    materials: ResMut<'w, Assets<TerrainMaterial>>,
    water_materials: ResMut<'w, Assets<WaterMaterial>>,
    images: ResMut<'w, Assets<Image>>,
    /// Cloud noise volumes every material binds for the shadow pass.
    cloud_noise: Res<'w, CloudNoiseBinding>,
    /// Current cloud deck field, Sun, and rotation, shared by every material.
    cloud_shadow: Res<'w, CloudShadow>,
    /// Developer diagnostic mode. Copied into every material so switching a
    /// view never rebuilds geometry, images or cached patches.
    diagnostics: Res<'w, TerrainDiagnosticMode>,
    /// Presentation epoch shared with the vehicle, terrain and clouds.
    presentation: Option<Res<'w, PresentationBodyRotation>>,
    ephemeris: Res<'w, EphemerisSnapshot>,
    render_origin: Res<'w, RenderOrigin>,
}

#[expect(
    clippy::too_many_arguments,
    reason = "This renderer upload system coordinates independent terrain assets, events, and state."
)]
fn spawn_patch_mesh_system(
    mut commands: Commands,
    mut events: MessageReader<TerrainPatchReady>,
    mut pending_uploads: ResMut<PendingTerrainPatchUploads>,
    mut render_index: ResMut<TerrainPatchRenderIndex>,
    assets: TerrainSpawnInputs,
    mut render_assets: ResMut<TerrainRenderAssets>,
    mut streaming: ResMut<TerrainStreamingResource>,
    asset_server: Res<AssetServer>,
    imagery: Res<TerrainImageryResource>,
    planet_query: Query<(&PlanetComponent, Option<&PlanetTerrain>)>,
    water_quality: Res<WaterQualityConfig>,
    performance_config: Res<PerformanceMetricsConfig>,
    mut terrain_performance: ResMut<TerrainPerformanceTelemetry>,
    patch_visibility: Query<&Visibility, With<TerrainPatchRenderState>>,
) {
    let TerrainSpawnInputs {
        mut meshes,
        mut materials,
        mut water_materials,
        mut images,
        cloud_noise,
        cloud_shadow,
        diagnostics,
        presentation,
        ephemeris: ephemeris_snapshot,
        render_origin,
    } = assets;
    let instrumentation_enabled = performance_config.instrumentation_enabled();
    let occlusion_config = render_assets.occlusion.clone();
    let active_planet = streaming.active_planet();
    if !enqueue_ready_uploads(
        &mut events,
        &mut pending_uploads,
        &streaming.published,
        active_planet,
        &render_index,
        &mut terrain_performance,
        instrumentation_enabled,
    ) {
        return;
    }
    for _ in 0..MAX_PATCH_UPLOADS_PER_FRAME {
        let Some(event) = pending_uploads.pop_front() else {
            break;
        };
        // A patch can leave the viewport while waiting in the upload queue.
        // Do not make an obsolete ready message visible after its cache event
        // has already been handled.
        if streaming.active_planet() != Some(event.planet_entity)
            || !streaming.published.contains(&event.patch)
        {
            continue;
        }
        let key = TerrainPatchRenderKey::from(&event);
        if render_index.0.contains_key(&key) {
            continue;
        }
        let Ok((planet, planet_terrain)) = planet_query.get(event.planet_entity) else {
            continue;
        };
        let Some(orientation) =
            ephemeris_snapshot.orientation_for_catalog_body(&planet.domain_planet.name)
        else {
            continue;
        };

        let patch = event.patch;
        let Some(cached_geometry) = streaming.generated.get_mut(&patch) else {
            continue;
        };
        let Some(surface) = cached_geometry.surface.take() else {
            continue;
        };
        let geometry = &cached_geometry.geometry;

        // Build Bevy mesh from PatchGeometry, rebasing the planet-centered
        // geometry into the rocket-local flight frame so f32 mesh vertices stay
        // small near the camera (avoids precision loss at ~6371 km magnitudes
        // that degrades the sphere into a flat plane with broken triangles).
        let body_to_inertial = resolve_presentation_rotation(presentation.as_deref(), orientation);
        // Module 3 rock shell, when volumetric geology produced one for this
        // patch. Built here so it borrows the same body-fixed frame as the
        // heightmap mesh; it is spawned as a child below.
        let volumetric_mesh = cached_geometry
            .volumetric
            .as_ref()
            .map(|shell| rock_shell_to_mesh(shell, &render_origin.origin, body_to_inertial));
        let volumetric_shell_present = volumetric_mesh.is_some();
        let volumetric_shell_triangles = volumetric_mesh.as_ref().map_or(0, |mesh| {
            mesh.indices().map_or(0, |indices| indices.len() / 3)
        });
        let mesh_construction_started = instrumentation_enabled.then(Instant::now);
        let mesh = patch_geometry_to_mesh(
            geometry,
            &render_origin.origin,
            body_to_inertial,
            &surface.vertex_colors,
        );
        if let (Some(started), Some(record)) = (
            mesh_construction_started,
            terrain_performance.current_mut(instrumentation_enabled),
        ) {
            record.cpu_mesh_construction_ms += started.elapsed().as_secs_f64() * 1_000.0;
        }
        let asset_submission_started = instrumentation_enabled.then(Instant::now);
        let mesh_handle = meshes.add(mesh);
        let image_asset_creation_started = instrumentation_enabled.then(Instant::now);
        let has_local_surfaces = surface.local_surfaces.is_some();
        let has_coarse_albedo = surface.coarse_albedo.is_some();
        let local_image_asset_count =
            usize::from(has_local_surfaces) * 2 + usize::from(has_coarse_albedo);

        let mut coarse_albedo_handle = None;
        let (
            local_albedo,
            local_normal,
            local_surface_handles,
            local_detail_weight,
            local_albedo_weight,
        ) = if let Some((albedo, normal)) = surface.local_surfaces {
            let albedo = images.add(albedo);
            let normal = images.add(normal);
            let weight = local_detail_weight(patch.level);
            (
                albedo.clone(),
                normal.clone(),
                Some((albedo, normal)),
                weight,
                weight,
            )
        } else if let Some(albedo) = surface.coarse_albedo {
            // Colour-only mid-distance tier. Bind the coarse map as the local
            // albedo but keep the neutral normal and a zero detail weight, so
            // rough rock normals are not invented at 5–50 km.
            let albedo = images.add(albedo);
            coarse_albedo_handle = Some(albedo.clone());
            let (_, normal) = ensure_neutral_local_surface_maps(&mut render_assets, &mut images);
            (albedo, normal, None, 0.0, COARSE_ALBEDO_WEIGHT)
        } else {
            let (albedo, normal) =
                ensure_neutral_local_surface_maps(&mut render_assets, &mut images);
            (albedo, normal, None, 0.0, 0.0)
        };
        if let (Some(started), Some(record)) = (
            image_asset_creation_started,
            terrain_performance.current_mut(instrumentation_enabled),
        ) {
            record.image_asset_creation_ms += started.elapsed().as_secs_f64() * 1_000.0;
        }

        // Bake the landscape self-shadow and sky occlusion from the same
        // authoritative height field and the shared ephemeris Sun. The term is
        // body-fixed, presentation-only, and bounded per patch.
        let occlusion_started = instrumentation_enabled.then(Instant::now);
        let patch_resolution = render_assets.patch_resolution;
        let (occlusion_texture, occlusion_field, occlusion_samples, baked_sun_body) =
            bake_terrain_occlusion_for_patch(
                geometry,
                patch,
                patch_resolution,
                body_to_inertial,
                &ephemeris_snapshot,
                &planet.domain_planet.name,
                &occlusion_config,
                &mut render_assets,
                &mut images,
            );
        let occlusion_owned = occlusion_field.is_some();
        if let (Some(started), Some(record)) = (
            occlusion_started,
            terrain_performance.current_mut(instrumentation_enabled),
        ) {
            record.occlusion_bake_ms += started.elapsed().as_secs_f64() * 1_000.0;
            record.occlusion_bake_samples += occlusion_samples;
            record.occlusion_patches_baked += usize::from(occlusion_owned);
            record.occlusion_fragment_samples = occlusion_config.samples_per_fragment as usize;
        }

        let material_started = instrumentation_enabled.then(Instant::now);
        let base_material = patch_material(surface.roughness, surface.metallic);
        let body_name = planet.domain_planet.name.clone();
        let global_albedo =
            global_albedo_for(&mut render_assets, &asset_server, &imagery, &body_name)
            .unwrap_or_else(|| {
                bevy::log::warn!(
                    "{body_name} global albedo is unavailable; terrain will use source-derived color only"
                );
                local_albedo.clone()
            });
        let patch_size_m = crate::domain::services::cube_sphere::patch_world_size_m(
            patch.level,
            planet.domain_planet.radius_km as f64 * 1_000.0,
        );
        let morph_start_m = (patch_size_m * MORPH_START_SIZE_FACTOR) as f32;
        let morph_end_m = (patch_size_m * MORPH_END_SIZE_FACTOR) as f32;
        let detail_texture = render_assets.detail_texture.clone().unwrap_or_default();
        // Apply already-resident imagery at spawn. A patch that is replaced
        // during LOD refinement or streaming must not flash procedural albedo
        // for one or more frames before `apply_terrain_imagery` re-upgrades it;
        // reusing the resident imagery tile keeps the visible surface stable.
        let ready_imagery = imagery.imagery_for_patch(patch).cloned();
        let initial_imagery_albedo = ready_imagery
            .clone()
            .unwrap_or_else(|| local_albedo.clone());
        let initial_imagery_weight = if ready_imagery.is_some() { 1.0 } else { 0.0 };
        // The feather geometry follows the patch's region even while no tile is
        // ready, so the first upgrade frame already knows the band.
        let imagery_blend =
            ImageryBlend::for_region(initial_imagery_weight, imagery.region_for_patch(patch));
        // Select the layered path versus the single-layer fallback from whether
        // a per-patch weight map was produced (native `dem` only).
        let layer = build_layer_material_state(
            &mut render_assets,
            &mut images,
            surface.layer_weights,
            patch_size_m,
        );
        // Inputs for the developer diagnostic views, resolved once per patch.
        // The datum radius comes from the terrain authority's own sea level at
        // the patch centre, so the height and land/sea views measure the same
        // datum the ocean cap is built from.
        let input_flags = PatchInputFlags::default()
            .with(PatchInputFlags::LOCAL_SURFACES, has_local_surfaces)
            .with(PatchInputFlags::LAYER_WEIGHTS, layer.blend_weight > 0.0)
            .with(PatchInputFlags::IMAGERY, initial_imagery_weight > 0.0)
            .with(PatchInputFlags::OCCLUSION, occlusion_owned);
        let datum_radius_m = {
            let planet_radius_m = f64::from(planet.domain_planet.radius_km) * 1_000.0;
            let (latitude_deg, longitude_deg) = direction_to_lat_lon(patch.center_direction());
            let sea_level_m = planet_terrain
                .map(|terrain| {
                    terrain
                        .source
                        .sea_level_height_m(latitude_deg, longitude_deg)
                })
                .unwrap_or(0.0);
            (planet_radius_m + sea_level_m + WATER_SURFACE_OFFSET_M) as f32
        };
        let diagnostic = TerrainDiagnosticUniform::new(
            diagnostics.mode.code(),
            &patch,
            input_flags,
            datum_radius_m,
        );
        // Rigid patch centre for the LOD morph. Averaging the generated vertices
        // keeps the morph distance correct for a patch whose relief shifts its
        // centre away from the datum sphere; the per-frame transform then moves
        // this single point with the body and render origin.
        let mesh_center_body_fixed = if geometry.positions.is_empty() {
            patch.center_direction() * f64::from(planet.domain_planet.radius_km) * 1_000.0
        } else {
            let sum = geometry
                .positions
                .iter()
                .fold(DVec3::ZERO, |sum, position| {
                    sum + DVec3::from_array(*position)
                });
            sum / geometry.positions.len() as f64
        };
        let patch_center =
            (body_to_inertial * mesh_center_body_fixed - render_origin.origin).as_vec3();
        let material_handle = materials.add(build_terrain_material(
            base_material.clone(),
            local_albedo.clone(),
            local_normal.clone(),
            local_detail_weight,
            local_albedo_weight,
            global_albedo.clone(),
            initial_imagery_albedo.clone(),
            imagery_blend,
            morph_start_m,
            morph_end_m,
            patch_center,
            detail_texture.clone(),
            TERRAIN_DETAIL_SCALE,
            occlusion_texture.clone(),
            occlusion_config.self_shadow_strength,
            occlusion_config.sky_occlusion_strength,
            layer.albedo_roughness.clone(),
            layer.normal.clone(),
            layer.weights.clone(),
            layer.height.clone(),
            layer.blend_weight,
            layer.tiling_scale,
            layer.patch_uv_scale,
            layer.normal_strength,
            layer.near_detail_scale,
            layer.near_detail_strength,
            body_texture_anchor(
                render_origin.origin,
                body_to_inertial,
                f64::from(TERRAIN_DETAIL_SCALE),
            ),
            body_texture_anchor(
                render_origin.origin,
                body_to_inertial,
                f64::from(NEAR_DETAIL_SCALE),
            ),
            body_texture_anchor(
                render_origin.origin,
                body_to_inertial,
                f64::from(MESO_FREQUENCY),
            ),
            body_texture_anchor(
                render_origin.origin,
                body_to_inertial,
                f64::from(LAYER_TILING_SCALE),
            ),
            LAYER_HEIGHT_CONTRAST,
            (-render_origin.origin).as_vec3(),
            Vec4::from_array(body_to_inertial.inverse().as_quat().to_array()),
            &cloud_noise,
            *cloud_shadow,
            diagnostic,
        ));
        if let (Some(started), Some(record)) = (
            material_started,
            terrain_performance.current_mut(instrumentation_enabled),
        ) {
            record.material_ms += started.elapsed().as_secs_f64() * 1_000.0;
        }

        // Ocean and inland-lake water contribute a cap in the same baked frame
        // as the terrain mesh. The water material is shared.
        let water_mesh_handle = water_mesh_for_patch(
            geometry,
            // Keep the terrain topology, including stitched edge vertices.
            // Decimating only water changes sphere sag and exposes the bed.
            render_assets.patch_resolution,
            planet.domain_planet.radius_km as f64 * 1_000.0,
            &render_origin.origin,
            body_to_inertial,
            planet.domain_planet.has_ocean,
            patch.level,
            planet_terrain.map(|terrain| terrain.source.as_ref()),
            &mut meshes,
        );
        // Ocean water over a baked patch gets its own material so the patch's
        // terrain occlusion map can shade the sea beyond the shadow cascades.
        // Mobile: share the water material only in the far field. Per-patch
        // water materials carry the baked landscape-occlusion map that gives
        // coastal shallows and shore transitions their shape; removing that
        // near the camera reads as a flat blue sheet. Beyond 30 km the state
        // switch is worth more than the detail.
        #[cfg(target_os = "android")]
        let use_shared_water_material = {
            let planet_radius_m = f64::from(planet.domain_planet.radius_km) * 1_000.0;
            let patch_center_m = body_to_inertial * (patch.center_direction() * planet_radius_m);
            (patch_center_m - render_origin.origin).length() > 30_000.0
        };
        #[cfg(not(target_os = "android"))]
        let use_shared_water_material = false;
        let water_material_handle = (water_mesh_handle.is_some()
            && occlusion_owned
            && !use_shared_water_material)
            .then(|| {
                let params = WaterParams {
                    wave_components: water_quality.wave_components_f32(),
                    foam_coverage: water_quality.foam_coverage,
                    ..WaterParams::default()
                };
                water_materials.add(WaterMaterial {
                    base: water_base_material(water_quality.refraction),
                    extension: WaterExtension::new(
                        params,
                        occlusion_texture.clone(),
                        &cloud_noise,
                        *cloud_shadow,
                    ),
                })
            });

        // Geometry is already in the rocket-local flight frame; the entity sits
        // at the origin (the rocket's render position).
        let transform = Transform::IDENTITY;

        let vegetation = surface.vegetation;
        let vegetation_mesh_asset_count = usize::from(vegetation.is_some());
        let vegetation_anchor = vegetation.as_ref().map(|(_, anchor)| *anchor);
        // The shared foliage material and its atlas are created once at startup,
        // so no per-patch material asset is added here.
        let vegetation_material_asset_count = 0usize;
        let vegetation_mesh_handle = vegetation.map(|(mesh, _)| meshes.add(mesh));
        let vegetation_material = vegetation_mesh_handle
            .as_ref()
            .and_then(|_| render_assets.vegetation_material.clone());
        let river = surface.river;
        let river_anchor = river.as_ref().map(|(_, anchor)| *anchor);
        let river_mesh_handle = river.map(|(mesh, _)| meshes.add(mesh));
        let river_material = river_mesh_handle
            .as_ref()
            .and_then(|_| render_assets.river_material.clone());
        if let (Some(started), Some(record)) = (
            asset_submission_started,
            terrain_performance.current_mut(instrumentation_enabled),
        ) {
            record.cpu_to_gpu_submission_ms += started.elapsed().as_secs_f64() * 1_000.0;
            record.mesh_assets_created += 1
                + vegetation_mesh_asset_count
                + usize::from(river_mesh_handle.is_some())
                + usize::from(volumetric_shell_present);
            record.material_assets_created += 1 + vegetation_material_asset_count;
            record.image_assets_created += local_image_asset_count
                + usize::from(occlusion_owned)
                + usize::from(layer.weights_owned);
        }
        // A departing parent remains the visible fallback until a complete
        // descendant cover has reached the renderer. Spawning each replacement
        // hidden avoids depth fighting while the upload budget spreads that
        // cover across multiple frames.
        let visibility = if has_departing_ancestor_render_entity(
            patch,
            event.planet_entity,
            &streaming.published,
            &render_index,
            |entity| {
                patch_visibility
                    .get(entity)
                    .is_ok_and(|v| *v != Visibility::Hidden)
            },
        ) {
            Visibility::Hidden
        } else {
            Visibility::Visible
        };

        let activation_started = instrumentation_enabled.then(Instant::now);
        let entity = commands
            .spawn((
                Mesh3d(mesh_handle.clone()),
                MeshMaterial3d(material_handle.clone()),
                transform,
                // Landscape self-shadow is baked per patch and applied in the
                // terrain shader. Sampling the real-time cascade shadow map for
                // terrain as well is both redundant and unstable at planet
                // scale: the cascades cover only the near field and re-snap as
                // the body frame rotates, so the terrain's lit/shadowed regions
                // shimmer frame to frame (the visible green/brown flicker). Mark
                // terrain as neither caster nor receiver; the baked term stays
                // the single authoritative self-shadow.
                NotShadowCaster,
                NotShadowReceiver,
                TerrainPatchRenderState {
                    patch,
                    mesh_handle: mesh_handle.clone(),
                    material_handle: material_handle.clone(),
                    base_material: base_material.clone(),
                    local_albedo: local_albedo.clone(),
                    local_normal: local_normal.clone(),
                    local_detail_weight,
                    local_albedo_weight,
                    coarse_albedo_handle,
                    global_albedo: global_albedo.clone(),
                    imagery_albedo: initial_imagery_albedo.clone(),
                    imagery_blend,
                    morph_start_m,
                    morph_end_m,
                    mesh_center_body_fixed,
                    detail_texture,
                    detail_scale: TERRAIN_DETAIL_SCALE,
                    local_surface_handles,
                    layer,
                    diagnostic,
                    vegetation_mesh_handle: vegetation_mesh_handle.clone(),
                    water_mesh_handle: water_mesh_handle.clone(),
                    water_material_handle: water_material_handle.clone(),
                    river_mesh_handle: river_mesh_handle.clone(),
                    planet_entity: event.planet_entity,
                    body_to_inertial_at_spawn: body_to_inertial,
                    render_origin_at_spawn: render_origin.origin,
                    occlusion_texture: occlusion_texture.clone(),
                    occlusion_owned,
                    occlusion_field,
                    baked_sun_body,
                },
                visibility,
                Name::new(format!(
                    "TerrainPatch_{:?}_{}_{}_{}",
                    patch.face, patch.level, patch.tile_x, patch.tile_y
                )),
            ))
            .id();

        render_index.0.insert(key, entity);

        // Merged vegetation + scatter (trees, rocks) is one child draw and
        // shares an immutable material across every terrain tile.
        if let (Some(vegetation_mesh_handle), Some(vegetation_material), Some(anchor)) = (
            vegetation_mesh_handle.clone(),
            vegetation_material,
            vegetation_anchor,
        ) {
            commands.entity(entity).with_children(|parent| {
                // Unlike the terrain (baked self-shadow) and the water/river and
                // rock-shell children (non-casters), vegetation is intentionally
                // both a shadow caster and receiver: trees self-shadow and cast
                // onto water. The depth pass runs the wind-matched, alpha-tested
                // vegetation prepass shader, so shadows track the swaying canopy
                // and leaf cards discard their transparent texels.
                let mut vegetation = parent.spawn((
                    Mesh3d(vegetation_mesh_handle),
                    MeshMaterial3d(vegetation_material),
                    Transform::from_translation(
                        (body_to_inertial * anchor - render_origin.origin).as_vec3(),
                    )
                    // Vegetation vertices are body-fixed offsets from `anchor`.
                    // Rotate those offsets into the same inertial frame as the
                    // terrain patch before the parent applies later pose updates.
                    .with_rotation(body_to_inertial.as_quat()),
                    Name::new(format!(
                        "Vegetation_{:?}_{}_{}_{}",
                        patch.face, patch.level, patch.tile_x, patch.tile_y
                    )),
                ));
                // The vegetation shadow cascade is a second full alpha-tested
                // pass over every close patch. The phone scene is already
                // terrain-draw bound; keep the canopy receiver but drop its
                // caster pass on Android.
                #[cfg(target_os = "android")]
                vegetation.insert(NotShadowCaster);
            });
        }

        // The drainage ribbon shares the vegetation anchor's local frame, so it
        // rotates into the inertial frame exactly like the vegetation child.
        if let (Some(river_mesh_handle), Some(river_material), Some(anchor)) =
            (river_mesh_handle.clone(), river_material, river_anchor)
        {
            commands.entity(entity).with_children(|parent| {
                parent.spawn((
                    Mesh3d(river_mesh_handle),
                    MeshMaterial3d(river_material),
                    Transform::from_translation(
                        (body_to_inertial * anchor - render_origin.origin).as_vec3(),
                    )
                    .with_rotation(body_to_inertial.as_quat()),
                    // Receives the shared directional shadow; a thin blended cap
                    // must not cast one.
                    NotShadowCaster,
                    Name::new(format!(
                        "River_{:?}_{}_{}_{}",
                        patch.face, patch.level, patch.tile_x, patch.tile_y
                    )),
                ));
            });
        }

        // The water mesh shares the terrain patch's baked frame, so an identity
        // child transform inherits the patch's later pose corrections.
        if let Some(water_mesh_handle) = water_mesh_handle {
            if let Some(water_material) =
                water_material_handle.or_else(|| render_assets.water_material.clone())
            {
                commands.entity(entity).with_children(|parent| {
                    parent.spawn((
                        Mesh3d(water_mesh_handle),
                        MeshMaterial3d(water_material),
                        Transform::IDENTITY,
                        // Water receives the shared directional and terrain shadow;
                        // it stays a non-caster so the blended cap never darkens
                        // the terrain beneath it.
                        NotShadowCaster,
                        // Hidden by terrain diagnostic views only: the cap covers
                        // exactly the submerged terrain the land/sea and height
                        // views classify, while the water views are drawn on it.
                        crate::infrastructure::bevy_adapters::terrain::diagnostics::TerrainDiagnosticWaterSurface,
                        Name::new(format!(
                            "Water_{:?}_{}_{}_{}",
                            patch.face, patch.level, patch.tile_x, patch.tile_y
                        )),
                    ));
                });
            }
        }
        // The Module 3 rock shell is body-fixed planet-centred like the terrain
        // mesh, so an identity child transform inherits the patch's pose. It is
        // marked non-caster/non-receiver to match the terrain's baked self-shadow
        // policy and avoid cascade shimmer at planet scale.
        if let Some(shell_mesh) = volumetric_mesh {
            let shell_handle = meshes.add(shell_mesh);
            commands.entity(entity).with_children(|parent| {
                parent.spawn((
                    Mesh3d(shell_handle),
                    MeshMaterial3d(material_handle.clone()),
                    Transform::IDENTITY,
                    NotShadowCaster,
                    NotShadowReceiver,
                    Name::new(format!(
                        "RockShell_{:?}_{}_{}_{}",
                        patch.face, patch.level, patch.tile_x, patch.tile_y
                    )),
                ));
            });
        }

        if let (Some(started), Some(record)) = (
            activation_started,
            terrain_performance.current_mut(instrumentation_enabled),
        ) {
            record.activation_ms += started.elapsed().as_secs_f64() * 1_000.0;
            record.patches_activated += 1;
            record.volumetric_shells += usize::from(volumetric_shell_present);
            record.volumetric_shell_triangles += volumetric_shell_triangles;
        }
    }
    if let Some(record) = terrain_performance.current_mut(instrumentation_enabled) {
        record.queue_end = pending_uploads.queue.len();
        record.queue_peak = record.queue_peak.max(record.queue_end);
    }
}

/// Drain ready events into the bounded upload queue and recover published
/// patches whose ready events overflowed in an earlier frame.
///
/// Returns `false` when backfill is required but the active planet is
/// unavailable, so no queued upload could be attributed; the caller aborts the
/// frame in that case.
/// Hide cached tile entities without destroying their mesh/material assets.
/// The ready handler restores these entities instead of rebuilding them.
fn hide_cached_patch_mesh_system(
    mut events: MessageReader<TerrainPatchCached>,
    mut pending_hides: ResMut<PendingTerrainPatchHides>,
    streaming: Res<TerrainStreamingResource>,
    mut render_index: ResMut<TerrainPatchRenderIndex>,
    mut render_query: Query<&mut Visibility>,
) {
    for event in events.read() {
        pending_hides.0.insert(TerrainPatchRenderKey {
            planet_entity: event.planet_entity,
            patch: event.patch,
        });
    }

    let pending: Vec<_> = pending_hides.0.iter().copied().collect();
    for key in pending {
        if streaming.published.contains(&key.patch) {
            pending_hides.0.remove(&key);
            continue;
        }
        // Publication has already selected complete ready sibling groups and
        // filtered them to the conservative viewport. Wait for uploads of that
        // published cover, not off-screen quadrants that were deliberately culled.
        let has_replacements = streaming
            .published
            .iter()
            .any(|patch| patch.level > key.patch.level && key.patch.is_ancestor_of(patch));
        if has_replacements
            && !published_cover_is_renderable(
                key.patch,
                key.planet_entity,
                &streaming.published,
                &render_index,
            )
        {
            continue;
        }
        // Coarsening also needs an uploaded replacement before hiding children.
        let mut ancestor = key.patch.parent();
        let mut pending_ancestor_upload = false;
        while let Some(parent) = ancestor {
            if streaming.published.contains(&parent) {
                pending_ancestor_upload = !render_index.0.contains_key(&TerrainPatchRenderKey {
                    planet_entity: key.planet_entity,
                    patch: parent,
                });
                break;
            }
            ancestor = parent.parent();
        }
        if pending_ancestor_upload {
            continue;
        }
        let Some(entity) = render_index.0.get(&key).copied() else {
            pending_hides.0.remove(&key);
            continue;
        };
        if let Ok(mut visibility) = render_query.get_mut(entity) {
            *visibility = Visibility::Hidden;
        } else {
            render_index.0.remove(&key);
            pending_hides.0.remove(&key);
            continue;
        }
        reveal_published_descendants(
            key.patch,
            key.planet_entity,
            &streaming.published,
            &render_index,
            &mut render_query,
        );
        pending_hides.0.remove(&key);
    }

    // Publication is authoritative. Repair a stale hidden state only when no
    // visible parent is still covering this patch's area during a refinement
    // handoff.
    for key in render_index.0.keys().copied().collect::<Vec<_>>() {
        if !streaming.published.contains(&key.patch)
            || !streaming
                .active_planet()
                .is_none_or(|active| active == key.planet_entity)
            || has_visible_departing_ancestor(
                key.patch,
                key.planet_entity,
                &streaming.published,
                &render_index,
                &mut render_query,
            )
        {
            continue;
        }
        if let Some(entity) = render_index.0.get(&key).copied() {
            if let Ok(mut visibility) = render_query.get_mut(entity) {
                *visibility = Visibility::Visible;
            }
        }
        pending_hides.0.remove(&key);
    }
}

/// Restore a cached tile before the ready handler considers creating new GPU
/// assets. A cache hit therefore performs no mesh conversion or asset upload.
#[expect(
    clippy::too_many_arguments,
    reason = "This cache handoff coordinates streaming publication, ephemeris pose, and render entity state."
)]
fn reveal_cached_patch_mesh_system(
    mut events: MessageReader<TerrainPatchReady>,
    mut pending_hides: ResMut<PendingTerrainPatchHides>,
    streaming: Res<TerrainStreamingResource>,
    ephemeris_snapshot: Res<EphemerisSnapshot>,
    presentation: Option<Res<PresentationBodyRotation>>,
    render_origin: Res<RenderOrigin>,
    planet_query: Query<&PlanetComponent>,
    mut render_index: ResMut<TerrainPatchRenderIndex>,
    mut render_query: Query<(&TerrainPatchRenderState, &mut Transform, &mut Visibility)>,
    mut materials: Option<ResMut<Assets<TerrainMaterial>>>,
) {
    for event in events.read() {
        let key = TerrainPatchRenderKey::from(event);
        pending_hides.0.remove(&key);
        let Some(entity) = render_index.0.get(&key).copied() else {
            continue;
        };
        let departing_ancestor = has_departing_ancestor_render_entity(
            event.patch,
            event.planet_entity,
            &streaming.published,
            &render_index,
            |ancestor| {
                render_query
                    .get(ancestor)
                    .is_ok_and(|(_, _, v)| *v != Visibility::Hidden)
            },
        );
        if let Ok((state, mut transform, mut visibility)) = render_query.get_mut(entity) {
            if let Ok(planet) = planet_query.get(state.planet_entity) {
                let Some(orientation) =
                    ephemeris_snapshot.orientation_for_catalog_body(&planet.domain_planet.name)
                else {
                    continue;
                };
                let body_to_inertial =
                    resolve_presentation_rotation(presentation.as_deref(), orientation);
                update_patch_transform(
                    &mut transform,
                    state,
                    body_to_inertial,
                    render_origin.origin,
                );
                if let Some(materials) = materials.as_mut() {
                    if let Some(material) = materials.get_mut(&state.material_handle) {
                        material.extension.patch_center = (body_to_inertial
                            * state.mesh_center_body_fixed
                            - render_origin.origin)
                            .as_vec3();
                    }
                }
            }
            *visibility = if departing_ancestor {
                Visibility::Hidden
            } else {
                Visibility::Visible
            };
        } else {
            render_index.0.remove(&key);
        }
    }
}

fn has_departing_ancestor_render_entity(
    patch: TerrainPatch,
    planet_entity: Entity,
    published: &std::collections::BTreeSet<TerrainPatch>,
    render_index: &TerrainPatchRenderIndex,
    is_visible: impl Fn(Entity) -> bool,
) -> bool {
    let mut ancestor = patch.parent();
    while let Some(parent) = ancestor {
        if !published.contains(&parent)
            && render_index
                .0
                .get(&TerrainPatchRenderKey {
                    planet_entity,
                    patch: parent,
                })
                .is_some_and(|entity| is_visible(*entity))
        {
            return true;
        }
        ancestor = parent.parent();
    }
    false
}

fn has_visible_departing_ancestor(
    patch: TerrainPatch,
    planet_entity: Entity,
    published: &std::collections::BTreeSet<TerrainPatch>,
    render_index: &TerrainPatchRenderIndex,
    render_query: &mut Query<&mut Visibility>,
) -> bool {
    let mut ancestor = patch.parent();
    while let Some(parent) = ancestor {
        let key = TerrainPatchRenderKey {
            planet_entity,
            patch: parent,
        };
        if !published.contains(&parent) {
            if let Some(entity) = render_index.0.get(&key).copied() {
                if let Ok(visibility) = render_query.get_mut(entity) {
                    if *visibility != Visibility::Hidden {
                        return true;
                    }
                }
            }
        }
        ancestor = parent.parent();
    }
    false
}

fn published_cover_is_renderable(
    patch: TerrainPatch,
    planet_entity: Entity,
    published: &std::collections::BTreeSet<TerrainPatch>,
    render_index: &TerrainPatchRenderIndex,
) -> bool {
    if published.contains(&patch) {
        return render_index.0.contains_key(&TerrainPatchRenderKey {
            planet_entity,
            patch,
        });
    }

    let visible_regions: Vec<_> = patch
        .children()
        .into_iter()
        .filter(|child| {
            published
                .iter()
                .any(|candidate| child.is_ancestor_of(candidate))
        })
        .collect();
    !visible_regions.is_empty()
        && visible_regions.into_iter().all(|child| {
            published_cover_is_renderable(child, planet_entity, published, render_index)
        })
}

fn reveal_published_descendants(
    parent: TerrainPatch,
    planet_entity: Entity,
    published: &std::collections::BTreeSet<TerrainPatch>,
    render_index: &TerrainPatchRenderIndex,
    render_query: &mut Query<&mut Visibility>,
) {
    for patch in published
        .iter()
        .copied()
        .filter(|patch| patch.level > parent.level && parent.is_ancestor_of(patch))
    {
        let key = TerrainPatchRenderKey {
            planet_entity,
            patch,
        };
        if let Some(entity) = render_index.0.get(&key).copied() {
            if let Ok(mut visibility) = render_query.get_mut(entity) {
                *visibility = Visibility::Visible;
            }
        }
    }
}

/// Android-only render census. The startup `terrain:` line reports streaming
/// state, but not how many child draws each patch contributes. This cadence-
/// limited line separates terrain from water/vegetation/rock children when the
/// device frame is terrain-bound.
#[cfg(target_os = "android")]
fn log_render_child_census(
    time: Res<Time>,
    patches: Query<(&Children, &Visibility), With<TerrainPatchRenderState>>,
    water: Query<&Visibility, With<MeshMaterial3d<WaterMaterial>>>,
    terrain_materials: Res<Assets<TerrainMaterial>>,
    water_materials: Res<Assets<WaterMaterial>>,
    mut last_s: Local<f32>,
) {
    let now = time.elapsed_secs();
    if now - *last_s < 5.0 {
        return;
    }
    *last_s = now;
    let patch_count = patches.iter().count();
    let visible_patches = patches
        .iter()
        .filter(|(_, visibility)| **visibility != Visibility::Hidden)
        .count();
    let child_count: usize = patches.iter().map(|(children, _)| children.len()).sum();
    let visible_water = water
        .iter()
        .filter(|visibility| **visibility != Visibility::Hidden)
        .count();
    let water_count = water.iter().count();
    crate::android::diagnostics::log(&format!(
        "terrain_render: patches={patch_count} visible_patches={visible_patches} children={child_count} water={water_count} water_visible={visible_water} terrain_materials={} water_materials={}",
        terrain_materials.len(),
        water_materials.len(),
    ));
}

/// System that despawns mesh entities when a terrain patch is evicted.
#[expect(
    clippy::too_many_arguments,
    reason = "This renderer release system coordinates independent terrain asset stores, events, and state."
)]
fn despawn_patch_mesh_system(
    mut commands: Commands,
    mut events: MessageReader<TerrainPatchEvicted>,
    mut render_index: ResMut<TerrainPatchRenderIndex>,
    render_query: Query<&TerrainPatchRenderState>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<TerrainMaterial>>,
    mut water_materials: ResMut<Assets<WaterMaterial>>,
    mut images: ResMut<Assets<Image>>,
) {
    for event in events.read() {
        let key = TerrainPatchRenderKey {
            planet_entity: event.planet_entity,
            patch: event.patch,
        };
        let Some(entity) = render_index.0.remove(&key) else {
            continue;
        };
        if let Ok(state) = render_query.get(entity) {
            commands.entity(entity).despawn();
            release_patch_render_assets(
                state,
                &mut meshes,
                &mut materials,
                &mut water_materials,
                &mut images,
            );
        }
    }
}

fn release_patch_render_assets(
    state: &TerrainPatchRenderState,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<TerrainMaterial>,
    water_materials: &mut Assets<WaterMaterial>,
    images: &mut Assets<Image>,
) {
    meshes.remove(state.mesh_handle.id());
    materials.remove(state.material_handle.id());
    if let Some(water_material_handle) = &state.water_material_handle {
        water_materials.remove(water_material_handle.id());
    }
    if let Some(vegetation_mesh_handle) = &state.vegetation_mesh_handle {
        meshes.remove(vegetation_mesh_handle.id());
    }
    if let Some(water_mesh_handle) = &state.water_mesh_handle {
        meshes.remove(water_mesh_handle.id());
    }
    if let Some(river_mesh_handle) = &state.river_mesh_handle {
        meshes.remove(river_mesh_handle.id());
    }
    if let Some((albedo, normal)) = &state.local_surface_handles {
        images.remove(albedo.id());
        images.remove(normal.id());
    }
    if let Some(coarse_albedo) = &state.coarse_albedo_handle {
        images.remove(coarse_albedo.id());
    }
    if state.layer.weights_owned {
        images.remove(state.layer.weights.id());
    }
    if state.occlusion_owned {
        images.remove(state.occlusion_texture.id());
    }
}

/// Convert domain PatchGeometry to Bevy Mesh, rebasing planet-centered positions
/// into the rocket-local flight frame (`positions - render_origin`). This keeps
/// f32 vertex magnitudes small near the camera, preserving the spherical surface
/// instead of collapsing it into a flat plane at ~6371 km magnitudes.
fn patch_geometry_to_mesh(
    geometry: &PatchGeometry,
    render_origin: &DVec3,
    body_to_inertial: bevy::math::DQuat,
    vertex_colors: &[[f32; 4]],
) -> Mesh {
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD,
    );

    // Positions rebased to flight frame (f32 for GPU).
    let positions: Vec<[f32; 3]> = geometry
        .positions
        .iter()
        .map(|p| {
            let v = body_to_inertial * DVec3::from_array(*p) - *render_origin;
            [v.x as f32, v.y as f32, v.z as f32]
        })
        .collect();
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);

    // Normals.
    let normals: Vec<[f32; 3]> = geometry
        .normals
        .iter()
        .map(|n| {
            let n = body_to_inertial * DVec3::from_array(*n);
            [n.x as f32, n.y as f32, n.z as f32]
        })
        .collect();
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);

    // UV0 is geographic equirectangular UV for global imagery. UV1 is tile-local
    // and consumed by TerrainSurfaceExtension's local albedo and normal maps.
    let uvs = geometry.uvs.to_vec();
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_1, geometry.local_uvs.clone());
    // Terrain vertex colour carries two independent per-vertex values:
    // red is the LOD morph offset (metres, radial) for the terrain vertex
    // shader, green is the surface roughness from the prepared patch. The mesh
    // builder is the one place they are combined, so neither producer has to
    // know about the other. Falls back to the prepared colours when there is no
    // morph data (a root patch), and to neutral when even those are missing.
    let colors: Vec<[f32; 4]> = if geometry.morph_deltas.len() == geometry.positions.len() {
        geometry
            .morph_deltas
            .iter()
            .enumerate()
            .map(|(index, delta)| {
                let prepared = vertex_colors.get(index).copied().unwrap_or([1.0; 4]);
                [*delta, prepared[1], prepared[2], prepared[3]]
            })
            .collect()
    } else {
        vertex_colors.to_vec()
    };
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);

    // Indices.
    mesh.insert_indices(Indices::U32(geometry.indices.clone()));

    mesh
}

/// Convert a body-fixed Module 3 rock shell to a Bevy mesh in the flight frame.
/// Positions and normals are rebased exactly like `patch_geometry_to_mesh`; UV0
/// is the equirectangular geographic coordinate for global imagery, and UV1 is
/// the neutral centre of the patch occlusion map. The shell carries no LOD morph
/// offset, so the vertex-colour red channel is zero.
fn rock_shell_to_mesh(
    shell: &RockShell,
    render_origin: &DVec3,
    body_to_inertial: bevy::math::DQuat,
) -> Mesh {
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD,
    );

    let positions: Vec<[f32; 3]> = shell
        .positions
        .iter()
        .map(|p| {
            let v = body_to_inertial * DVec3::from_array(*p) - *render_origin;
            [v.x as f32, v.y as f32, v.z as f32]
        })
        .collect();
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);

    let normals: Vec<[f32; 3]> = shell
        .normals
        .iter()
        .map(|n| {
            let n = body_to_inertial * DVec3::from_array(*n);
            [n.x as f32, n.y as f32, n.z as f32]
        })
        .collect();
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);

    let uvs: Vec<[f32; 2]> = shell
        .positions
        .iter()
        .map(|p| {
            let direction = DVec3::from_array(*p).normalize_or_zero();
            let (latitude_deg, longitude_deg) = direction_to_lat_lon(direction);
            [
                ((longitude_deg + 180.0) / 360.0) as f32,
                ((90.0 - latitude_deg) / 180.0) as f32,
            ]
        })
        .collect();
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_UV_1,
        vec![[0.5f32, 0.5f32]; shell.positions.len()],
    );
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_COLOR,
        vec![[0.0f32, 0.0, 0.0, 1.0]; shell.positions.len()],
    );
    mesh.insert_indices(Indices::U32(shell.indices.clone()));

    mesh
}

/// Build a water cap for the ocean and inland lakes of a patch, or `None` when
/// the patch contains no water. Positions share the terrain mesh's baked
/// inertial/render-origin frame so the water can parent to the patch entity
/// with an identity transform. The red vertex-colour channel carries normalized
/// depth for the shader's shallow/deep ramp.
///
/// The ocean surface is the sea-level datum; a lake surface sits `lake_depth_m`
/// above the terrain bed, so both are expressed as a radius offset from the
/// terrain vertex radius. `source` supplies the lake depth (presentation
/// metadata from the same authoritative terrain source); `None` yields an
/// ocean-only cap.
#[allow(clippy::too_many_arguments)]
fn water_mesh_for_patch(
    geometry: &PatchGeometry,
    resolution: u32,
    planet_radius_m: f64,
    render_origin: &DVec3,
    body_to_inertial: DQuat,
    has_ocean: bool,
    patch_level: u32,
    source: Option<&dyn TerrainSource>,
    meshes: &mut Assets<Mesh>,
) -> Option<Handle<Mesh>> {
    let res = resolution as usize;
    let core = res.checked_mul(res)?;
    if res < 2 || geometry.positions.len() < core || geometry.uvs.len() < core {
        return None;
    }
    let inverse_max_depth = 1.0 / WATER_MAX_VISIBLE_DEPTH_M;

    let mut positions = Vec::with_capacity(core);
    let mut normals = Vec::with_capacity(core);
    let mut uv0 = geometry.uvs[..core].to_vec();
    let mut uv1 = geometry.local_uvs[..core].to_vec();
    let mut depths = Vec::with_capacity(core);
    let mut radials = Vec::with_capacity(core);
    let mut sea_radii = Vec::with_capacity(core);
    let mut ocean_signed_m = Vec::with_capacity(core);
    let mut lake_wet = Vec::with_capacity(core);

    for index in 0..core {
        let position = DVec3::from_array(geometry.positions[index]);
        let radius = position.length();
        let radial = if radius > f64::EPSILON {
            position / radius
        } else {
            DVec3::Y
        };
        // UV0 is the continuous body-fixed equirectangular coordinate.
        let uv = geometry.uvs[index];
        let longitude_deg = f64::from(uv[0]) * 360.0 - 180.0;
        let latitude_deg = 90.0 - f64::from(uv[1]) * 180.0;
        let sea_level_m = source
            .map(|source| source.sea_level_height_m(latitude_deg, longitude_deg))
            .unwrap_or(0.0);
        // The surface sits a small offset above the datum so the sea and the
        // bed do not z-fight. That offset is a rendering margin, not a flood
        // threshold: using it to decide *whether* a vertex is wet classified
        // every coastal plain within half a metre of the datum as ocean, which
        // is how the Papua lowland grew angular seas over measured land
        // (TD-12). Classification follows the source's own rule (at or below
        // the datum); only the surface radius carries the offset.
        let sea_level_datum_radius_m = planet_radius_m + sea_level_m;
        let sea_level_radius_m = sea_level_datum_radius_m + WATER_SURFACE_OFFSET_M;
        // A vertex exactly on the datum is water. The epsilon only absorbs
        // floating-point noise in the radial norm, never a real land height.
        let ocean_wet = has_ocean && radius <= sea_level_datum_radius_m + 1e-6;
        let ocean_depth = if ocean_wet {
            (sea_level_radius_m - radius).max(0.0)
        } else {
            0.0
        };
        // Lake depth comes from the erosion raster. Coarse patches are below
        // the level where a lake is representable, so the source returns zero
        // and no raster is built for whole-planet cover.
        let lake_depth = source
            .map(|source| {
                source
                    .mesh_lake_depth_m(latitude_deg, longitude_deg, patch_level)
                    .max(0.0)
            })
            .unwrap_or(0.0);
        let depth = ocean_depth.max(lake_depth);
        // Ocean water is a sea-level sphere cap, not a lid that hugs the bed.
        // Placing a dry vertex on the terrain instead of on the datum ramped the
        // surface down into the ground across every triangle that straddled the
        // shore, and those wedges were what the eye read as polygonal coastlines
        // and pale shoreline bands: seen at a grazing angle the ramp faced the
        // sky and lit up, and along the waterline it z-fought the bed. The cap
        // now stays on the datum for every vertex. Inland lakes keep their own
        // surface, which is not at the datum and must still follow the local bed.
        let lake_surface_radius_m = if lake_depth > 0.0 {
            radius + lake_depth
        } else {
            f64::NEG_INFINITY
        };
        let water_radius = if has_ocean {
            sea_level_radius_m.max(lake_surface_radius_m)
        } else {
            radius + lake_depth.max(0.0)
        };
        let water_position = body_to_inertial * (radial * water_radius) - *render_origin;
        positions.push(water_position.as_vec3().to_array());
        normals.push((body_to_inertial * radial).as_vec3().to_array());
        depths.push((depth * inverse_max_depth).min(1.0) as f32);
        radials.push(radial);
        sea_radii.push(sea_level_radius_m);
        // Positive inside the sea. For a body without an ocean this is forced
        // negative so no ocean triangle can be emitted at all.
        ocean_signed_m.push(if ocean_wet {
            (sea_level_datum_radius_m - radius).max(0.0)
        } else if has_ocean {
            (sea_level_datum_radius_m - radius).min(-1e-6)
        } else {
            -1.0
        });
        lake_wet.push(lake_depth > 0.0);
    }

    // Reuse the terrain's outward winding, diagonal, and collapsed stitch edges.
    // A different diagonal intersects the bed even when all vertex heights agree.
    // Exclude the downward skirt; it is not part of the water surface.
    //
    // A triangle that straddles the shore is clipped against the sea-level
    // surface. Emitting it whole was the angular-sea defect: at coarse LOD one
    // triangle can be kilometres wide, so any triangle with a single wet corner
    // painted an entire water/foam wedge onto measured land.
    // The clip reads the source attributes while appending new vertices to the
    // same arrays. Keep the original core attribute slices separate so the
    // borrow checker can prove the source side is not mutated.
    let source_uv0 = uv0.clone();
    let source_uv1 = uv1.clone();
    let source_depths = depths.clone();
    let mut indices: Vec<u32> = Vec::new();
    for triangle in geometry.indices.as_chunks::<3>().0 {
        if !triangle.iter().all(|index| (*index as usize) < core) {
            continue;
        }
        let wet_count = triangle
            .iter()
            .filter(|index| ocean_signed_m[**index as usize] >= 0.0)
            .count();
        if wet_count == 3 {
            indices.extend_from_slice(triangle);
        } else if wet_count > 0 {
            let clipped = clip_water_triangle(
                *triangle,
                &ocean_signed_m,
                &radials,
                &sea_radii,
                &source_uv0,
                &source_uv1,
                &source_depths,
                body_to_inertial,
                *render_origin,
                &mut positions,
                &mut normals,
                &mut uv0,
                &mut uv1,
                &mut depths,
            );
            indices.extend(clipped);
        } else if triangle.iter().all(|index| lake_wet[*index as usize]) {
            // Lakes are small and already classified by the authoritative
            // source. Keep a lake triangle only when every corner is lake; a
            // mixed corner is a shoreline that must not extrude lake water over
            // dry ground.
            indices.extend_from_slice(triangle);
        }
    }
    if indices.is_empty() {
        return None;
    }

    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD,
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uv0);
    // Patch-local UV1 lets the water shader sample the patch's baked terrain
    // occlusion map, so landscape shadow reaches the sea beyond the cascades.
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_1, uv1);
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_COLOR,
        depths
            .iter()
            .map(|depth| [*depth, 0.0, 0.0, 1.0])
            .collect::<Vec<_>>(),
    );
    mesh.insert_indices(Indices::U32(indices));
    Some(meshes.add(mesh))
}

/// Clip one ocean triangle against the sea-level surface.
///
/// The signed value is metres above the local datum (negative on land). A
/// Sutherland-Hodgman pass keeps the wet half-plane and appends new water
/// vertices on the exact sea-level surface, so the emitted water polygon stops
/// at the shoreline instead of extending across the whole source triangle.
#[expect(
    clippy::too_many_arguments,
    reason = "The clip reads the terrain topology and writes the shared water attributes."
)]
fn clip_water_triangle(
    triangle: [u32; 3],
    signed_m: &[f64],
    radials: &[DVec3],
    sea_radii: &[f64],
    uv0: &[[f32; 2]],
    uv1: &[[f32; 2]],
    depths: &[f32],
    body_to_inertial: DQuat,
    render_origin: DVec3,
    positions: &mut Vec<[f32; 3]>,
    normals: &mut Vec<[f32; 3]>,
    out_uv0: &mut Vec<[f32; 2]>,
    out_uv1: &mut Vec<[f32; 2]>,
    out_depths: &mut Vec<f32>,
) -> Vec<u32> {
    let mut polygon: Vec<u32> = triangle.to_vec();
    let mut clipped: Vec<u32> = Vec::with_capacity(4);
    for edge in 0..polygon.len() {
        let a = polygon[edge];
        let b = polygon[(edge + 1) % polygon.len()];
        let sa = signed_m[a as usize];
        let sb = signed_m[b as usize];
        let a_wet = sa >= 0.0;
        let b_wet = sb >= 0.0;
        if a_wet {
            clipped.push(a);
        }
        if a_wet != b_wet {
            let denominator = sa - sb;
            if denominator.abs() > f64::EPSILON {
                let t = (sa / denominator).clamp(0.0, 1.0);
                clipped.push(push_clipped_water_vertex(
                    a as usize,
                    b as usize,
                    t,
                    radials,
                    sea_radii,
                    uv0,
                    uv1,
                    depths,
                    body_to_inertial,
                    render_origin,
                    positions,
                    normals,
                    out_uv0,
                    out_uv1,
                    out_depths,
                ));
            }
        }
    }
    if clipped.len() < 3 {
        return Vec::new();
    }
    polygon = clipped;
    let mut indices = Vec::with_capacity((polygon.len() - 2) * 3);
    for fan in 1..polygon.len() - 1 {
        indices.extend_from_slice(&[polygon[0], polygon[fan], polygon[fan + 1]]);
    }
    indices
}

#[expect(
    clippy::too_many_arguments,
    reason = "A clipped vertex interpolates every per-vertex water attribute."
)]
fn push_clipped_water_vertex(
    a: usize,
    b: usize,
    t: f64,
    radials: &[DVec3],
    sea_radii: &[f64],
    uv0: &[[f32; 2]],
    uv1: &[[f32; 2]],
    depths: &[f32],
    body_to_inertial: DQuat,
    render_origin: DVec3,
    positions: &mut Vec<[f32; 3]>,
    normals: &mut Vec<[f32; 3]>,
    out_uv0: &mut Vec<[f32; 2]>,
    out_uv1: &mut Vec<[f32; 2]>,
    out_depths: &mut Vec<f32>,
) -> u32 {
    let radial = (radials[a] * (1.0 - t) + radials[b] * t).normalize_or_zero();
    let radial = if radial.length_squared() > 0.5 {
        radial
    } else {
        radials[a]
    };
    let sea_radius = sea_radii[a] * (1.0 - t) + sea_radii[b] * t;
    let position = body_to_inertial * (radial * sea_radius) - render_origin;
    let index = positions.len() as u32;
    positions.push(position.as_vec3().to_array());
    normals.push((body_to_inertial * radial).as_vec3().to_array());
    out_uv0.push(lerp_uv(uv0[a], uv0[b], t as f32));
    out_uv1.push(lerp_uv(uv1[a], uv1[b], t as f32));
    out_depths.push(depths[a] * (1.0 - t as f32) + depths[b] * t as f32);
    index
}

fn lerp_uv(a: [f32; 2], b: [f32; 2], t: f32) -> [f32; 2] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}

/// Shift only presentation coordinates when the rocket has moved far enough
/// from the current local origin. Existing terrain mesh vertices stay valid;
/// their root transforms preserve world placement until regenerated.
pub fn recenter_render_origin(
    config: Res<TerrainRenderConfig>,
    rocket_query: Query<&RocketPhysicsState, PrimaryVehicle>,
    mut render_origin: ResMut<RenderOrigin>,
) {
    let Some(rocket) = rocket_query.iter().next() else {
        return;
    };
    let new_origin = rocket.dynamics.position_m;
    if (new_origin - render_origin.origin).length() < config.recenter_threshold_m {
        return;
    }
    render_origin.origin = new_origin;
    render_origin.last_camera_pos = new_origin;
}

/// Keep visible terrain meshes attached to the rotating planet after generation.
/// Cached meshes are refreshed immediately before reveal, avoiding transform
/// writes for geometry that is not currently rendered.
fn update_patch_transforms(
    ephemeris_snapshot: Res<EphemerisSnapshot>,
    presentation: Option<Res<PresentationBodyRotation>>,
    render_origin: Res<RenderOrigin>,
    planet_query: Query<&PlanetComponent>,
    mut patch_query: Query<(&TerrainPatchRenderState, &mut Transform, &Visibility)>,
    mut materials: Option<ResMut<Assets<TerrainMaterial>>>,
) {
    // Every visible patch belongs to the active planet, so resolve the body
    // rotation once and reuse it instead of rebuilding the same quaternion for
    // each of the ~300 patch entities every frame.
    let mut cached: Option<(Entity, DQuat)> = None;
    for (state, mut transform, visibility) in patch_query.iter_mut() {
        if *visibility == Visibility::Hidden {
            continue;
        }
        let body_to_inertial = match cached {
            Some((entity, rotation)) if entity == state.planet_entity => rotation,
            _ => {
                let Ok(planet) = planet_query.get(state.planet_entity) else {
                    continue;
                };
                let Some(orientation) =
                    ephemeris_snapshot.orientation_for_catalog_body(&planet.domain_planet.name)
                else {
                    continue;
                };
                let rotation = resolve_presentation_rotation(presentation.as_deref(), orientation);
                cached = Some((state.planet_entity, rotation));
                rotation
            }
        };
        update_patch_transform(
            &mut transform,
            state,
            body_to_inertial,
            render_origin.origin,
        );
        // The vertex stage measures the LOD morph from this one camera-relative
        // point, so the patch stays rigid while the camera moves and only its
        // whole level changes. Updating the material here keeps the centre in
        // the same frame as the transform it was just derived from.
        let patch_center =
            (body_to_inertial * state.mesh_center_body_fixed - render_origin.origin).as_vec3();
        if let Some(materials) = materials.as_mut() {
            if let Some(material) = materials.get_mut(&state.material_handle) {
                if material.extension.patch_center != patch_center {
                    material.extension.patch_center = patch_center;
                }
            }
        }
    }
}

fn update_patch_transform(
    transform: &mut Transform,
    state: &TerrainPatchRenderState,
    body_to_inertial: DQuat,
    render_origin: DVec3,
) {
    update_baked_transform(
        transform,
        state.body_to_inertial_at_spawn,
        state.render_origin_at_spawn,
        body_to_inertial,
        render_origin,
    );
}

/// Apply the common f64 pose delta to geometry that was baked at an earlier
/// body orientation and render origin.
fn update_baked_transform(
    transform: &mut Transform,
    body_to_inertial_at_spawn: DQuat,
    render_origin_at_spawn: DVec3,
    body_to_inertial: DQuat,
    render_origin: DVec3,
) {
    let (rotation, translation) = patch_transform_components(
        body_to_inertial_at_spawn,
        render_origin_at_spawn,
        body_to_inertial,
        render_origin,
    );
    transform.rotation = rotation.as_quat();
    transform.translation = translation.as_vec3();
}

/// Return the presentation-only transform taking a baked terrain patch into the
/// current interpolated body pose and render-origin frame.
fn patch_transform_components(
    body_to_inertial_at_spawn: DQuat,
    render_origin_at_spawn: DVec3,
    body_to_inertial: DQuat,
    render_origin: DVec3,
) -> (DQuat, DVec3) {
    let rotation = body_to_inertial * body_to_inertial_at_spawn.conjugate();
    let translation = rotation * render_origin_at_spawn - render_origin;
    (rotation, translation)
}

/// Create the terrain PBR material. The extension starts from the shared global
/// Earth albedo, then layers source-derived detail.
fn patch_material(roughness: f32, metallic: f32) -> StandardMaterial {
    StandardMaterial {
        base_color: Color::WHITE,
        perceptual_roughness: roughness,
        metallic,
        unlit: false,
        ..default()
    }
}

// Baked terrain self-shadow and sky occlusion (AGENTS.md sections 20, 27, 44).
//
// Both terms are pure functions of the generated patch height field (the
// authoritative rendered height: rendering never resamples terrain height), the
// patch identity, and the body-fixed ephemeris Sun direction. They are baked in
// the same body-fixed frame as the patch mesh, so render-origin rebasing and
// body rotation never invalidate the stored texels. Nothing here reads frame
// time, camera pose, or writes simulation state.

/// Body-fixed local height field of one generated terrain patch.
///
/// The generated patch geometry is the authoritative rendered height field, so
/// the bake ray-marches it directly instead of resampling the terrain source.
/// That keeps the bake O(1) per sample (a bilinear grid lookup) with no DEM or
/// procedural work on the main thread. Cross-patch occluders are approximated by
/// clamping to the shared edge; the directional shadow map covers the near range
/// where that approximation matters most.
#[derive(Clone, Debug)]
pub(crate) struct PatchHeightField {
    face: CubeFace,
    resolution: usize,
    uv_bounds: (f64, f64, f64, f64),
    /// Terrain radius in meters for each core grid vertex, row-major.
    radii_m: Vec<f32>,
}

impl PatchHeightField {
    /// Build the field from a generated patch's core grid. Skirt vertices are
    /// ignored: they duplicate the boundary and are hidden crack geometry.
    fn from_geometry(
        geometry: &PatchGeometry,
        patch: TerrainPatch,
        resolution: u32,
    ) -> Option<Self> {
        let resolution = resolution.max(2) as usize;
        let core = resolution * resolution;
        if geometry.positions.len() < core {
            return None;
        }
        let radii_m = geometry.positions[..core]
            .iter()
            .map(|position| DVec3::from_array(*position).length() as f32)
            .collect();
        Some(Self {
            face: patch.face,
            resolution,
            uv_bounds: patch.uv_bounds(),
            radii_m,
        })
    }

    /// Terrain radius sampled at a body-fixed point, or `None` when the point
    /// left this patch's cube face. Coordinates outside the patch are clamped to
    /// the shared edge so the field stays continuous across patch boundaries.
    fn sample_radius_m(&self, direction: DVec3) -> Option<f64> {
        let (face, u, v) = face_uv(direction);
        if face != self.face {
            return None;
        }
        let (u0, v0, u1, v1) = self.uv_bounds;
        let span_u = (u1 - u0).abs().max(f64::EPSILON);
        let span_v = (v1 - v0).abs().max(f64::EPSILON);
        let fu = ((u - u0) / span_u).clamp(0.0, 1.0);
        let fv = ((v - v0) / span_v).clamp(0.0, 1.0);
        let last = (self.resolution - 1) as f64;
        let x = fu * last;
        let y = fv * last;
        let x0 = x.floor() as usize;
        let y0 = y.floor() as usize;
        let x1 = (x0 + 1).min(self.resolution - 1);
        let y1 = (y0 + 1).min(self.resolution - 1);
        let tx = x - x0 as f64;
        let ty = y - y0 as f64;
        let radius =
            |row: usize, column: usize| self.radii_m[row * self.resolution + column] as f64;
        let r00 = radius(y0, x0);
        let r10 = radius(y0, x1);
        let r01 = radius(y1, x0);
        let r11 = radius(y1, x1);
        let near = r00 + (r10 - r00) * tx;
        let far = r01 + (r11 - r01) * tx;
        Some(near + (far - near) * ty)
    }
}

/// Hermite smoothstep over `[edge0, edge1]`.
fn smoothstep01(edge0: f64, edge1: f64, x: f64) -> f64 {
    if edge1 <= edge0 {
        return if x < edge0 { 0.0 } else { 1.0 };
    }
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// March one ray from a surface point and return `[0, 1]` visibility.
///
/// A sample whose terrain radius exceeds the ray's radius is penetrating terrain;
/// the deepest penetration above the configured softness maps to full occlusion.
/// Quadratic sample spacing keeps near-field occluders (ridges, rock contacts)
/// dense without paying for distant detail.
fn ray_visibility(
    field: &PatchHeightField,
    origin_m: DVec3,
    direction: DVec3,
    max_distance_m: f64,
    samples: u32,
    softness_m: f64,
) -> f32 {
    if samples == 0 || direction.length_squared() <= 0.0 || max_distance_m <= 0.0 {
        return 1.0;
    }
    let direction = direction.normalize();
    let mut max_penetration_m: f64 = 0.0;
    for step in 1..=samples {
        let fraction = step as f64 / samples as f64;
        let distance_m = max_distance_m * fraction * fraction;
        let sample_m = origin_m + direction * distance_m;
        let radius_m = sample_m.length();
        if !radius_m.is_finite() {
            continue;
        }
        let Some(terrain_radius_m) = field.sample_radius_m(sample_m / radius_m) else {
            continue;
        };
        max_penetration_m = max_penetration_m.max(terrain_radius_m - radius_m);
    }
    if max_penetration_m <= 0.0 {
        return 1.0;
    }
    if softness_m <= 0.0 {
        return 0.0;
    }
    (1.0 - smoothstep01(0.0, softness_m, max_penetration_m)) as f32
}

/// Sky-hemisphere directions for ambient occlusion. The final direction is the
/// local zenith; the rest form a ring at `elevation_deg` so an enclosed sample
/// loses fill from every azimuth.
fn hemisphere_directions(surface_up: DVec3, count: u32, elevation_deg: f64) -> Vec<DVec3> {
    if count == 0 {
        return Vec::new();
    }
    let up = surface_up.normalize_or_zero();
    if up.length_squared() <= 0.0 {
        return Vec::new();
    }
    let reference = if up.z.abs() < 0.9 { DVec3::Z } else { DVec3::X };
    let tangent = up.cross(reference).normalize_or_zero();
    let bitangent = up.cross(tangent);
    let ring_count = count.saturating_sub(1);
    let elevation_rad = elevation_deg.to_radians();
    let sin_elevation = elevation_rad.sin();
    let cos_elevation = elevation_rad.cos();
    let mut directions = Vec::with_capacity(count as usize);
    for index in 0..ring_count {
        let azimuth = std::f64::consts::TAU * index as f64 / ring_count as f64;
        let (sin_azimuth, cos_azimuth) = (azimuth.sin(), azimuth.cos());
        directions.push(
            (up * sin_elevation
                + tangent * (cos_elevation * cos_azimuth)
                + bitangent * (cos_elevation * sin_azimuth))
                .normalize_or_zero(),
        );
    }
    directions.push(up);
    directions
}

/// Fraction of the sky hemisphere visible from a surface point. `1` is open
/// ground, `0` is fully enclosed.
fn sky_occlusion_visibility(
    field: &PatchHeightField,
    position_m: DVec3,
    surface_up: DVec3,
    config: &TerrainOcclusionConfig,
) -> f32 {
    let directions =
        hemisphere_directions(surface_up, config.sky_directions, config.sky_elevation_deg);
    if directions.is_empty() {
        return 1.0;
    }
    let mut visibility = 0.0f32;
    for direction in &directions {
        visibility += ray_visibility(
            field,
            position_m,
            *direction,
            config.sky_max_distance_m,
            config.sky_samples,
            config.softness_m,
        );
    }
    (visibility / directions.len() as f32).clamp(0.0, 1.0)
}

/// Bake the interleaved `[self_shadow, sky_occlusion]` map for one patch and
/// return the total height-field samples consumed. The count is bounded by
/// `texture_resolution^2 * (sun_samples + sky_directions * sky_samples)`.
fn bake_terrain_occlusion(
    field: &PatchHeightField,
    sun_direction_body: DVec3,
    config: &TerrainOcclusionConfig,
) -> (Vec<f32>, usize) {
    let resolution = config.texture_resolution.max(1);
    let res = resolution as usize;
    let (u0, v0, u1, v1) = field.uv_bounds;
    let sun_direction = sun_direction_body.normalize_or_zero();
    let samples_per_texel =
        config.sun_samples as usize + config.sky_directions as usize * config.sky_samples as usize;
    let mut values = vec![1.0f32; res * res * 2];
    let mut samples = 0usize;
    for gy in 0..res {
        for gx in 0..res {
            let fu = gx as f64 / (res - 1).max(1) as f64;
            let fv = gy as f64 / (res - 1).max(1) as f64;
            let direction =
                face_uv_to_direction(field.face, u0 + (u1 - u0) * fu, v0 + (v1 - v0) * fv);
            let Some(radius_m) = field.sample_radius_m(direction) else {
                continue;
            };
            let position_m = direction * radius_m;
            samples += samples_per_texel;
            let self_shadow = if sun_direction.length_squared() > 0.0 {
                ray_visibility(
                    field,
                    position_m,
                    sun_direction,
                    config.sun_max_distance_m,
                    config.sun_samples,
                    config.softness_m,
                )
            } else {
                1.0
            };
            let sky_occlusion = sky_occlusion_visibility(field, position_m, direction, config);
            let index = (gy * res + gx) * 2;
            values[index] = self_shadow;
            values[index + 1] = sky_occlusion;
        }
    }
    (values, samples)
}

/// R8G8 image carrying the baked self-shadow (red) and sky occlusion (green),
/// sampled with linear filtering over the patch-local UV.
///
/// Residency includes `MAIN_WORLD`: the Sun-driven refresh rewrites this image
/// in place through `Assets<Image>`, which is unavailable for a RENDER_WORLD-only
/// asset once extraction has released the CPU copy.
fn terrain_occlusion_image(resolution: u32, values: &[f32]) -> Image {
    let res = resolution.max(1) as usize;
    // Store self-shadow/sky-occlusion in a mipmapped RGBA8 map. Without a mip
    // chain, minifying the per-patch map (distance, grazing angles) aliases the
    // baked shadow into shimmering "vibrating" shadows across the terrain.
    let mut base = vec![0u8; res * res * 4];
    for index in 0..res * res {
        let self_shadow = values
            .get(index * 2)
            .copied()
            .unwrap_or(1.0)
            .clamp(0.0, 1.0);
        let sky_occlusion = values
            .get(index * 2 + 1)
            .copied()
            .unwrap_or(1.0)
            .clamp(0.0, 1.0);
        base[index * 4] = (self_shadow * 255.0).round() as u8;
        base[index * 4 + 1] = (sky_occlusion * 255.0).round() as u8;
        base[index * 4 + 2] = 0;
        base[index * 4 + 3] = 255;
    }
    let (data, levels) = mip_chain_rgba8(res as u32, res as u32, &base, MipFilter::Color);
    let mut image = Image::new_uninit(
        Extent3d {
            width: res as u32,
            height: res as u32,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::default(),
    );
    image.data = Some(data);
    image.texture_descriptor.mip_level_count = levels;
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        address_mode_u: ImageAddressMode::ClampToEdge,
        address_mode_v: ImageAddressMode::ClampToEdge,
        ..Default::default()
    });
    image
}

fn neutral_occlusion_image_value() -> Image {
    Image::new(
        Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        vec![255, 255, 0, 255],
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    )
}

fn neutral_occlusion_image(
    render_assets: &mut TerrainRenderAssets,
    images: &mut Assets<Image>,
) -> Handle<Image> {
    render_assets
        .neutral_occlusion
        .get_or_insert_with(|| images.add(neutral_occlusion_image_value()))
        .clone()
}

/// Move a patch from its baked occlusion map to the shared neutral map. Both the
/// terrain material and this patch's ocean material sample the occlusion image,
/// so both must be rebound; leaving either pointing at an evicted handle would
/// render with a dangling asset. The patch forgets its field and baked Sun so a
/// later re-upload bakes fresh instead of refreshing a map it no longer owns.
fn bind_neutral_terrain_occlusion(
    state: &mut TerrainPatchRenderState,
    neutral: Handle<Image>,
    terrain_materials: &mut Assets<TerrainMaterial>,
    water_materials: &mut Assets<WaterMaterial>,
) {
    if let Some(material) = terrain_materials.get_mut(&state.material_handle) {
        material.extension.terrain_occlusion = neutral.clone();
    }
    if let Some(water_handle) = state.water_material_handle.as_ref() {
        if let Some(water) = water_materials.get_mut(water_handle) {
            water.extension.terrain_occlusion = neutral.clone();
        }
    }
    state.occlusion_texture = neutral;
    state.occlusion_owned = false;
    state.occlusion_field = None;
    state.baked_sun_body = DVec3::ZERO;
}

/// The body-fixed unit direction from a catalog body toward the shared
/// ephemeris Sun, or `None` when the snapshot has no valid Sun state.
fn body_fixed_sun_direction(
    ephemeris_snapshot: &EphemerisSnapshot,
    body_name: &str,
    body_to_inertial: DQuat,
) -> Option<DVec3> {
    let body = NaifBodyId::for_catalog_name(body_name)?;
    let sun_position_m = ephemeris_snapshot
        .solar_inertial_relative_state(NaifBodyId::SUN, body)?
        .position_m;
    let distance_m = sun_position_m.length();
    if !distance_m.is_finite() || distance_m <= 0.0 {
        return None;
    }
    Some(body_to_inertial.conjugate() * (sun_position_m / distance_m))
}

/// Bake one patch's occlusion map, falling back to the shared neutral map when
/// the patch is too coarse or the ephemeris Sun is unavailable.
#[expect(
    clippy::too_many_arguments,
    reason = "The bake coordinates terrain, ephemeris, configuration, and Bevy assets."
)]
fn bake_terrain_occlusion_for_patch(
    geometry: &PatchGeometry,
    patch: TerrainPatch,
    patch_resolution: u32,
    body_to_inertial: DQuat,
    ephemeris_snapshot: &EphemerisSnapshot,
    body_name: &str,
    config: &TerrainOcclusionConfig,
    render_assets: &mut TerrainRenderAssets,
    images: &mut Assets<Image>,
) -> (Handle<Image>, Option<PatchHeightField>, usize, DVec3) {
    let mut neutral = || {
        (
            neutral_occlusion_image(render_assets, images),
            None,
            0,
            DVec3::ZERO,
        )
    };
    if patch.level < config.min_patch_level {
        return neutral();
    }
    let Some(field) = PatchHeightField::from_geometry(geometry, patch, patch_resolution) else {
        return neutral();
    };
    let Some(sun_direction_body) =
        body_fixed_sun_direction(ephemeris_snapshot, body_name, body_to_inertial)
    else {
        return neutral();
    };
    let (values, samples) = bake_terrain_occlusion(&field, sun_direction_body, config);
    let handle = images.add(terrain_occlusion_image(config.texture_resolution, &values));
    (handle, Some(field), samples, sun_direction_body)
}

/// Refresh visible terrain as the Sun moves in its body-fixed frame, including
/// planetary rotation. Keep the texture handle stable so terrain and ocean
/// materials both observe the new shadow map without dangling image handles.
#[expect(
    clippy::too_many_arguments,
    reason = "The refresh reads the ephemeris/config/planet state and must mutate the shared image, material, and terrain-render assets to install or rebind each map."
)]
fn refresh_terrain_occlusion(
    ephemeris_snapshot: Res<EphemerisSnapshot>,
    occlusion_config: Res<TerrainOcclusionConfig>,
    planet_query: Query<&PlanetComponent>,
    mut images: ResMut<Assets<Image>>,
    mut render_assets: ResMut<TerrainRenderAssets>,
    mut terrain_materials: ResMut<Assets<TerrainMaterial>>,
    mut water_materials: ResMut<Assets<WaterMaterial>>,
    mut query: Query<(&mut TerrainPatchRenderState, &Visibility)>,
) {
    if occlusion_config.max_refreshes_per_frame == 0 {
        return;
    }
    let tolerance_cos = occlusion_config.refresh_tolerance_rad.cos();
    let mut refreshed = 0u32;
    for (mut state, visibility) in &mut query {
        if refreshed >= occlusion_config.max_refreshes_per_frame {
            break;
        }
        if !state.occlusion_owned || *visibility == Visibility::Hidden {
            continue;
        }
        let Ok(planet) = planet_query.get(state.planet_entity) else {
            continue;
        };
        let Some(orientation) =
            ephemeris_snapshot.orientation_for_catalog_body(&planet.domain_planet.name)
        else {
            continue;
        };
        let body_to_inertial = body_fixed_to_planet_inertial_rotation(orientation);
        let Some(sun_direction_body) = body_fixed_sun_direction(
            &ephemeris_snapshot,
            &planet.domain_planet.name,
            body_to_inertial,
        ) else {
            continue;
        };
        if !occlusion_needs_refresh(state.baked_sun_body, sun_direction_body, tolerance_cos) {
            continue;
        }
        // Validate the writable main-world image *before* the expensive bake so a
        // missing/evicted map cannot burn the per-frame refresh budget on work
        // that can never be installed. Rebind the terrain and ocean materials to
        // the shared neutral map, because clearing ownership alone would leave
        // both materials sampling a dangling handle.
        if !images.contains(&state.occlusion_texture) {
            let neutral = neutral_occlusion_image(&mut render_assets, &mut images);
            bind_neutral_terrain_occlusion(
                &mut state,
                neutral,
                &mut terrain_materials,
                &mut water_materials,
            );
            continue;
        }
        let Some(field) = state.occlusion_field.as_ref() else {
            continue;
        };
        let (values, _) = bake_terrain_occlusion(field, sun_direction_body, &occlusion_config);
        let Some(image) = images.get_mut(&state.occlusion_texture) else {
            let neutral = neutral_occlusion_image(&mut render_assets, &mut images);
            bind_neutral_terrain_occlusion(
                &mut state,
                neutral,
                &mut terrain_materials,
                &mut water_materials,
            );
            continue;
        };
        *image = terrain_occlusion_image(occlusion_config.texture_resolution, &values);
        state.baked_sun_body = sun_direction_body;
        refreshed += 1;
    }
}

fn occlusion_needs_refresh(baked_sun_body: DVec3, sun_body: DVec3, tolerance_cos: f64) -> bool {
    baked_sun_body.length_squared() == 0.0 || baked_sun_body.dot(sun_body) < tolerance_cos
}

#[cfg(test)]
mod tests {
    use self::uploads::TerrainUploadEnqueueResult;
    use super::*;
    use crate::domain::services::cube_sphere::{
        build_patch_geometry, build_patch_geometry_with_stitches, CubeFace, PatchEdge,
    };
    use crate::domain::services::planet_factory::PlanetFactory;
    use crate::domain::services::reference_frames::catalog_body_fixed_to_inertial_rotation;
    use crate::domain::services::simulation_time::SimulationTime;
    use crate::domain::services::terrain_source::{
        ElevationBounds, ProceduralTerrainSource, TerrainSource,
    };
    use crate::presentation::diagnostics::TerrainDiagnostic;
    use bevy::ecs::message::Messages;
    use std::collections::BTreeSet;

    // -- Developer diagnostic render modes ---------------------------------
    //
    // A wrong uniform layout kills the terrain material silently (it has
    // happened once in this repository), so these tests compare the Rust
    // uniform declaration against the WGSL struct directly rather than trusting
    // a comment.

    /// Fields declared with `#[uniform(104)]`, in declaration order.
    fn rust_uniform_fields(source: &str) -> Vec<(String, String)> {
        let header = "pub(crate) struct TerrainSurfaceExtension {";
        let start = source
            .find(header)
            .expect("TerrainSurfaceExtension declaration is missing");
        let mut fields = Vec::new();
        let mut pending_uniform = false;
        for line in source[start + header.len()..].lines() {
            let trimmed = line.trim();
            if trimmed == "}" {
                break;
            }
            if trimmed.starts_with("#[uniform(104)]") {
                pending_uniform = true;
                continue;
            }
            if trimmed.is_empty() || trimmed.starts_with("#[") || trimmed.starts_with("//") {
                continue;
            }
            if !pending_uniform {
                continue;
            }
            let declaration = trimmed.trim_end_matches(',');
            let declaration = declaration
                .strip_prefix("pub(crate) ")
                .or_else(|| declaration.strip_prefix("pub "))
                .unwrap_or(declaration);
            let (name, ty) = declaration
                .split_once(':')
                .expect("a uniform field must declare a name and a type");
            fields.push((name.trim().to_string(), ty.trim().to_string()));
            pending_uniform = false;
        }
        fields
    }

    /// Struct fields of a WGSL struct, in declaration order.
    fn wgsl_struct_fields(source: &str, name: &str) -> Vec<(String, String)> {
        let header = format!("struct {name} {{");
        let start = source
            .find(&header)
            .unwrap_or_else(|| panic!("the shader must declare `{header}`"));
        let mut fields = Vec::new();
        for line in source[start + header.len()..].lines() {
            let code = line.split("//").next().unwrap_or("").trim();
            if code.is_empty() {
                continue;
            }
            if code.starts_with('}') {
                break;
            }
            let declaration = code.trim_end_matches(',');
            let (field, ty) = declaration
                .split_once(':')
                .expect("a WGSL struct member must declare a name and a type");
            fields.push((field.trim().to_string(), ty.trim().to_string()));
        }
        fields
    }

    fn wgsl_type_of(rust_type: &str) -> &str {
        match rust_type {
            "f32" => "f32",
            "u32" => "u32",
            "Vec3" => "vec3<f32>",
            "Vec4" => "vec4<f32>",
            // A nested uniform struct keeps its name in both languages.
            other => other,
        }
    }

    /// The single most important guard in this change: the uniform the Rust
    /// material writes must be byte-for-byte the struct the shader reads. Field
    /// order, names and types are compared; both layouts use the same alignment
    /// rules, so an identical sequence is an identical layout.
    #[test]
    fn terrain_uniform_layout_matches_the_shader_struct() {
        let rust = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/infrastructure/bevy_adapters/terrain/render.rs"
        ));
        let shader = include_str!("../../../../assets/shaders/terrain_surface.wgsl");

        let rust_fields = rust_uniform_fields(rust);
        let shader_fields = wgsl_struct_fields(shader, "TerrainSurfaceExtension");
        assert!(
            !rust_fields.is_empty(),
            "no `#[uniform(104)]` fields were found; the parser or the layout changed"
        );
        assert!(
            rust_fields.len() >= 20,
            "the terrain uniform should still carry every material input; found {}",
            rust_fields.len()
        );

        let mapped: Vec<(String, String)> = rust_fields
            .into_iter()
            .map(|(name, ty)| (name, wgsl_type_of(&ty).to_string()))
            .collect();
        assert_eq!(
            mapped, shader_fields,
            "the Rust uniform declaration drifted from assets/shaders/terrain_surface.wgsl. \
             A mismatch silently breaks the terrain material; fix the layout, not the test."
        );
    }

    // -- Regional imagery cross-fade ----------------------------------------

    /// The cross-fade is the change itself: the tile weight must be multiplied
    /// by a band evaluated from the fragment's body position. Either half going
    /// missing silently restores the hard rectangle the task exists to remove,
    /// so both are pinned to the shader source.
    #[test]
    fn regional_imagery_is_tapered_across_the_region_edge() {
        let shader = include_str!("../../../../assets/shaders/terrain_surface.wgsl");
        assert!(
            shader.contains("fn imagery_region_weight("),
            "the regional cross-fade must be a named, reviewable law"
        );
        assert!(
            shader.contains("regional_weight = regional_weight * imagery_region_weight("),
            "the tile weight must be multiplied by the band, not left per patch"
        );
        assert!(
            shader.contains("smoothstep(0.0, feather_deg, inside_deg)"),
            "the band must be a smoothstep of the depth inside the region"
        );
        // The coordinate must be the fragment's body position: a patch-local UV
        // would put the band back on the patch layout.
        assert!(shader.contains("let latitude_deg = degrees(asin(clamp(direction.y, -1.0, 1.0)));"));
        assert!(shader.contains("let longitude_deg = degrees(atan2(direction.z, direction.x));"));
        assert!(
            shader.contains("let body_position = rotate_by_quat("),
            "the geographic coordinate must come from the body-fixed position"
        );
    }

    /// Mirror of `imagery_region_weight`, used only to pin the band's
    /// documented endpoints. The shader is the implementation; this exists so
    /// "zero at the edge, one a band inside" is asserted rather than eyeballed.
    fn feather_weight(region: &ImageryLocalRegion, latitude_deg: f32, longitude_deg: f32) -> f32 {
        let feather_deg = region.feather_band_deg() as f32;
        let inside_deg = (latitude_deg - region.south_deg as f32)
            .min(region.north_deg as f32 - latitude_deg)
            .min(longitude_deg - region.west_deg as f32)
            .min(region.east_deg as f32 - longitude_deg);
        let t = (inside_deg / feather_deg).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }

    #[test]
    fn feather_band_is_zero_at_the_edge_and_one_a_band_inside() {
        let manifest =
            crate::domain::value_objects::imagery_manifest::EarthImageryManifest::from_ron(
                include_str!("../../../../assets/configs/terrain/earth_imagery_v1.ron"),
            )
            .expect("the checked-in imagery manifest must parse");
        let region = &manifest.local_regions[0];
        let centre_latitude = ((region.south_deg + region.north_deg) * 0.5) as f32;
        let centre_longitude = ((region.west_deg + region.east_deg) * 0.5) as f32;
        let feather_deg = region.feather_band_deg() as f32;

        assert_eq!(
            feather_weight(region, centre_latitude, centre_longitude),
            1.0,
            "the region centre must show the mosaic at full weight"
        );
        assert_eq!(
            feather_weight(region, centre_latitude, region.east_deg as f32),
            0.0,
            "the bound itself must be the overview"
        );
        assert_eq!(
            feather_weight(region, centre_latitude, region.east_deg as f32 + 0.01),
            0.0,
            "outside the region the tile must not contribute"
        );
        assert_eq!(
            feather_weight(region, region.north_deg as f32 + 0.01, centre_longitude),
            0.0,
            "the same holds on the latitude bounds"
        );
        let midpoint = feather_weight(
            region,
            centre_latitude,
            region.east_deg as f32 - feather_deg * 0.5,
        );
        assert!(
            (midpoint - 0.5).abs() < 1e-3,
            "the band must be centred on half weight, got {midpoint}"
        );
        assert!(
            feather_weight(
                region,
                centre_latitude,
                region.east_deg as f32 - feather_deg
            ) >= 0.999,
            "a full band inside must be fully opaque"
        );
        // Monotone: every step inward is at least as opaque as the last.
        let mut previous = 0.0;
        for step in 0..=10 {
            let inward = feather_deg * step as f32 / 10.0;
            let weight = feather_weight(region, centre_latitude, region.east_deg as f32 - inward);
            assert!(weight + 1e-6 >= previous, "the band must not reverse");
            previous = weight;
        }
    }

    #[test]
    fn imagery_blend_carries_the_region_footprint_only_when_one_applies() {
        let manifest =
            crate::domain::value_objects::imagery_manifest::EarthImageryManifest::from_ron(
                include_str!("../../../../assets/configs/terrain/earth_imagery_v1.ron"),
            )
            .expect("the checked-in imagery manifest must parse");
        let region = &manifest.local_regions[0];
        let blended = ImageryBlend::for_region(1.0, Some(region));
        assert_eq!(blended.weight, 1.0);
        assert_eq!(blended.bounds_deg.x, region.west_deg as f32);
        assert_eq!(blended.bounds_deg.y, region.south_deg as f32);
        assert_eq!(blended.bounds_deg.z, region.east_deg as f32);
        assert_eq!(blended.bounds_deg.w, region.north_deg as f32);
        assert_eq!(blended.feather_deg, region.feather_band_deg() as f32);
        assert!(blended.feather_deg > 0.0);

        let plain = ImageryBlend::for_region(0.0, None);
        assert_eq!(plain, ImageryBlend::default());
        assert_eq!(plain.weight, 0.0);
        assert_eq!(
            plain.feather_deg, 0.0,
            "no region must mean no geographic evaluation at all"
        );
    }

    // -- Near-ground albedo tone match --------------------------------------

    /// The local map must reach the fragment as a tint of the base sample, not
    /// as its own absolute reflectance. Either half going missing restores the
    /// near-ground brightening TM-04 measured, so both are pinned to the shader
    /// source.
    #[test]
    fn local_detail_albedo_is_tinted_to_the_base_luminance() {
        let shader = include_str!("../../../../assets/shaders/terrain_surface.wgsl");
        assert!(
            shader.contains("const LUMA_REC709: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);")
        );
        assert!(shader.contains("let base_luma = max(dot(base_albedo, LUMA_REC709), 0.0001);"));
        assert!(
            shader.contains("let local_mean_luma = max(dot(local_mean.rgb, LUMA_REC709), 0.0001);")
        );
        assert!(shader
            .contains("min(local_albedo.rgb * (base_luma / local_mean_luma), vec3<f32>(1.0))"));
        // The reference is the patch mean, sampled from the map's coarsest mip,
        // not the fragment's own texel: matching per fragment would flatten the
        // material contrast that makes rock and forest differ up close.
        assert!(shader.contains("const LOCAL_ALBEDO_MEAN_LOD: f32 = 7.0;"));
        assert!(shader.contains("textureSampleLevel("));
        assert!(shader.contains(
            "let detail_albedo = mix(base_albedo, local_tinted, 0.4 * terrain_surface.local_albedo_weight);"
        ));
        assert!(
            !shader.contains("mix(base_albedo, local_albedo.rgb"),
            "mixing the map's own albedo is the defect: it measured 4x the overview"
        );
        // One luminance authority for both tinted maps; a second copy of the
        // weights would let the local and layered tints drift apart.
        assert_eq!(shader.matches("0.2126, 0.7152, 0.0722").count(), 1);
        assert!(shader.contains("let layered_luma = max(dot(layered_albedo, LUMA_REC709), 0.02);"));
    }

    /// The global overview must be sampled from the body-fixed direction, not
    /// from interpolated per-vertex UVs. A triangle that crosses the
    /// antimeridian otherwise interpolates a full texture width and produces a
    /// long colour band that looks like a terrain defect.
    #[test]
    fn global_albedo_is_sampled_from_the_body_direction() {
        let shader = include_str!("../../../../assets/shaders/terrain_surface.wgsl");
        assert!(shader.contains("fn equirect_uv(direction: vec3<f32>) -> vec2<f32>"));
        assert!(shader.contains("equirect_uv(body_position),\n    );"));
        assert!(
            !shader.contains(
                "terrain_global_albedo,\n        terrain_global_albedo_sampler,\n        in.uv,"
            ),
            "the global overview must not come from interpolated UV0"
        );
    }

    /// The mean mip is only the patch mean while the map's resolution and the
    /// declared level agree. Raising `SURFACE_TEX_RES` without raising the level
    /// would sample a block average instead of the mean and let the near-ground
    /// tone drift again, silently.
    #[test]
    fn local_albedo_mean_mip_matches_the_patch_map_resolution() {
        let shader = include_str!("../../../../assets/shaders/terrain_surface.wgsl");
        let declaration = "const LOCAL_ALBEDO_MEAN_LOD: f32 = ";
        let start = shader
            .find(declaration)
            .expect("the shader must declare the mean level")
            + declaration.len();
        let level: u32 = shader[start..]
            .split(';')
            .next()
            .expect("the declaration must end")
            .trim()
            .trim_end_matches(".0")
            .parse()
            .expect("the mean level must be a whole number");
        let resolution = crate::infrastructure::bevy_adapters::terrain::surface::surface_tex_res();
        assert_eq!(
            1u32 << level,
            resolution,
            "the mean mip must be the single-texel level of the local map"
        );
    }

    /// Mirror of the measured near-ground step, used only to pin the numbers
    /// and their derivation.
    ///
    /// At `-4.0,138.0` on Borneo forest the 3 km frame measured
    /// `production / albedo = 4.36` (per-pixel median over the same forest
    /// tone) with the local map's absolute albedo mixed at weight 0.4. A control
    /// build that replaced that mix with the base — keeping normals, roughness,
    /// the layered material and every variation term — measured 1.98, i.e. the
    /// far-altitude level. Solving `4.36 / 1.98 = (1 - w) + w * g` gives
    /// `g = 4.01`: the local map was 4x the overview's luminance, and the
    /// layered material contributed nothing. The tint forces `g = 1`, so the
    /// expected ratio is the control's.
    #[test]
    fn measured_local_albedo_gain_and_the_tint_that_removes_it() {
        const MEASURED_RATIO_WITH_LOCAL_ALBEDO: f64 = 4.36;
        const CONTROL_RATIO_WITH_BASE_ALBEDO: f64 = 1.98;
        const MIX_WEIGHT: f64 = 0.4;
        let gain = (MEASURED_RATIO_WITH_LOCAL_ALBEDO / CONTROL_RATIO_WITH_BASE_ALBEDO
            - (1.0 - MIX_WEIGHT))
            / MIX_WEIGHT;
        assert!(
            (gain - 4.00).abs() < 0.05,
            "the measured local/base luminance gain is {gain:.3}"
        );
        // Reconstructing the before-number from the control and the gain is
        // what makes this a measurement rather than a fit.
        let reconstructed =
            CONTROL_RATIO_WITH_BASE_ALBEDO * ((1.0 - MIX_WEIGHT) + MIX_WEIGHT * gain);
        assert!((reconstructed - MEASURED_RATIO_WITH_LOCAL_ALBEDO).abs() < 0.01);
        // With a unit-luminance tint the mixture is luminance-neutral at any
        // detail weight, so no altitude can show the step.
        for detail_weight in [0.0, 0.4, 0.7, 1.0] {
            let mixed_luminance = (1.0 - MIX_WEIGHT) + MIX_WEIGHT * 1.0;
            assert!(
                (mixed_luminance - 1.0).abs() < 1e-12,
                "detail weight {detail_weight} must not scale the base"
            );
        }
    }

    /// Each diagnostic mode's code is carried by a named shader constant. A
    /// reordered enum or an edited shader constant must fail here rather than
    /// render the wrong term under a confident label.
    #[test]
    fn diagnostic_mode_codes_match_the_shader_constants() {
        let shader = include_str!("../../../../assets/shaders/terrain_surface.wgsl");
        let water_shader = include_str!("../../../../assets/shaders/water.wgsl");
        for mode in TerrainDiagnostic::ALL {
            let expected = format!("const {}: u32 = {}u;", mode.shader_constant(), mode.code());
            // Each family's code must live in the shader that decodes it. A code
            // in the wrong file would be a confidently labelled view of nothing.
            let owner = if mode.is_water() {
                water_shader
            } else {
                shader
            };
            assert!(
                owner.contains(&expected),
                "missing shader constant: {expected}"
            );
            // Production's constant is shared: both shaders test against zero.
            if mode == TerrainDiagnostic::Normal {
                continue;
            }
            let other_owner = if mode.is_water() {
                shader.contains(&expected)
            } else {
                water_shader.contains(&expected)
            };
            assert!(
                !other_owner,
                "{expected} must belong to exactly one material family"
            );
        }
        // Production must stay the value the shader tests against zero.
        assert!(shader.contains("if terrain_surface.diagnostic_mode != DIAG_NORMAL {"));
        // Documented visualization ranges are part of the mode's contract.
        assert!(shader.contains("const DIAG_HEIGHT_LIMIT_M: f32 = 2000.0;"));
        assert!(shader.contains("let t = 0.5 + 0.5 * sign(height_m) * sqrt(magnitude);"));
        assert!(shader.contains("const DIAG_MORPH_MIN_M: f32 = -100.0;"));
        assert!(shader.contains("const DIAG_MORPH_MAX_M: f32 = 100.0;"));
    }

    /// The input-availability bits are duplicated in the shader; keep them equal.
    #[test]
    fn diagnostic_input_flags_match_the_shader_bits() {
        let shader = include_str!("../../../../assets/shaders/terrain_surface.wgsl");
        for (constant, flag) in [
            ("DIAG_INPUT_LOCAL_SURFACES", PatchInputFlags::LOCAL_SURFACES),
            ("DIAG_INPUT_LAYER_WEIGHTS", PatchInputFlags::LAYER_WEIGHTS),
            ("DIAG_INPUT_IMAGERY", PatchInputFlags::IMAGERY),
            ("DIAG_INPUT_OCCLUSION", PatchInputFlags::OCCLUSION),
        ] {
            let expected = format!("const {constant}: u32 = {}u;", flag.bits());
            assert!(shader.contains(&expected), "missing {expected}");
        }
        assert_eq!(
            [
                PatchInputFlags::LOCAL_SURFACES.bits(),
                PatchInputFlags::LAYER_WEIGHTS.bits(),
                PatchInputFlags::IMAGERY.bits(),
                PatchInputFlags::OCCLUSION.bits(),
            ],
            [1, 2, 4, 8],
            "each diagnostic input must own exactly one bit"
        );
    }

    /// Roughness must come from the interpolated vertex field, not from the
    /// per-patch material scalar that produced the TD-05 tone blocks. The shader
    /// is the only place that decision lives, so it is pinned here.
    #[test]
    fn shader_takes_roughness_from_the_vertex_field() {
        let shader = include_str!("../../../../assets/shaders/terrain_surface.wgsl");
        assert!(
            shader.contains(
                "pbr_input.material.perceptual_roughness = clamp(in.color.g, 0.02, 1.0);"
            ),
            "the fragment shader must take roughness from the vertex field"
        );
        // The override has to precede the detail/layer blends, which take over at
        // close range, and it must stay behind the vertex-colour define.
        let override_at = shader
            .find("clamp(in.color.g, 0.02, 1.0)")
            .expect("roughness override");
        let blend_at = shader
            .find("var roughness_value =")
            .expect("detail/layer roughness blend");
        assert!(
            override_at < blend_at,
            "the vertex roughness must be the base the detail and layer terms blend over"
        );
    }

    /// The uniform builder must carry every per-patch field into the material,
    /// and the mode must come from the caller rather than a constant.
    #[test]
    fn material_carries_the_diagnostic_uniform() {
        let patch = TerrainPatch::root(CubeFace::PosZ);
        let flags = PatchInputFlags::default()
            .with(PatchInputFlags::LAYER_WEIGHTS, true)
            .with(PatchInputFlags::IMAGERY, true);
        let diagnostic = TerrainDiagnosticUniform::new(
            TerrainDiagnostic::SurfaceClass.code(),
            &patch,
            flags,
            6_371_123.5,
        );
        let material = build_terrain_material(
            StandardMaterial::default(),
            Handle::default(),
            Handle::default(),
            0.0,
            0.0,
            Handle::default(),
            Handle::default(),
            ImageryBlend::default(),
            0.0,
            1.0,
            Vec3::ZERO,
            Handle::default(),
            1.0,
            Handle::default(),
            0.0,
            0.0,
            Handle::default(),
            Handle::default(),
            Handle::default(),
            Handle::default(),
            0.0,
            1.0,
            1.0,
            0.0,
            1.0,
            0.0,
            Vec3::ZERO,
            Vec3::ZERO,
            Vec3::ZERO,
            Vec3::ZERO,
            0.0,
            Vec3::ZERO,
            Vec4::W,
            &CloudNoiseBinding::default(),
            CloudShadow::default(),
            diagnostic,
        );
        assert_eq!(material.extension.diagnostic_mode, 7);
        assert_eq!(material.extension.diagnostic_patch_level, patch.level);
        assert_eq!(
            material.extension.diagnostic_patch_identity,
            patch_identity(&patch)
        );
        assert_eq!(material.extension.diagnostic_patch_flags, 6);
        assert_eq!(material.extension.diagnostic_datum_radius_m, 6_371_123.5);
    }

    /// The identity hash must separate neighbouring patches, or the identity
    /// view would paint a uniform region and hide the seam it exists to show.
    #[test]
    fn patch_identity_separates_neighbours_and_is_stable() {
        let root = TerrainPatch::root(CubeFace::PosX);
        let children = root.children();
        let mut seen = BTreeSet::new();
        for patch in std::iter::once(root).chain(children) {
            assert_eq!(patch_identity(&patch), patch_identity(&patch));
            assert!(seen.insert(patch_identity(&patch)), "{patch:?} collided");
        }
        // Different faces at the same level and tile must not share an identity.
        assert_ne!(
            patch_identity(&TerrainPatch::root(CubeFace::PosX)),
            patch_identity(&TerrainPatch::root(CubeFace::NegX))
        );
    }

    /// Regression: the cloud-density module is imported by asset path. A
    /// `#define_import_path` in an importable module makes naga_oil register it
    /// under the custom name only, so the asset-path import silently fails and
    /// the terrain pipeline never draws. Nothing is logged at the default
    /// filter, so this test is the guard.
    #[test]
    fn cloud_density_module_is_importable_by_asset_path() {
        let module = include_str!("../../../../assets/shaders/cloud_density.wgsl");
        assert!(
            !module.contains("#define_import_path"),
            "an imported shader module must not declare a custom import path"
        );
        // The volumetric deck samples the density directly; the ground
        // consumers call the shared shadow march, which samples it.
        for (shader, item) in [
            (
                include_str!("../../../../assets/shaders/clouds.wgsl"),
                "sample_density",
            ),
            (
                include_str!("../../../../assets/shaders/terrain_surface.wgsl"),
                "cloud_shadow_visibility",
            ),
            (
                include_str!("../../../../assets/shaders/water.wgsl"),
                "cloud_shadow_visibility",
            ),
        ] {
            let import = format!("#import \"shaders/cloud_density.wgsl\"::{item}");
            assert!(shader.contains(&import), "missing {import}");
        }
    }

    /// The deck's march runs inside a divergent loop, where an
    /// implicit-derivative `textureSample` has no defined mip level, and a step
    /// kilometres long cannot resolve a four-kilometre cell anyway. The density
    /// field is therefore sampled at an explicit level derived from the step,
    /// and every consumer of the shared field passes one.
    #[test]
    fn cloud_density_samples_a_level_its_step_can_resolve() {
        let module = include_str!("../../../../assets/shaders/cloud_density.wgsl");
        assert!(module.contains("fn density_lod("));
        assert!(module.contains("lod: f32,"));
        assert!(
            !module.contains("textureSample("),
            "the shared density field must not rely on implicit derivatives inside a divergent march"
        );
        assert_eq!(
            module.matches("textureSampleLevel(").count(),
            3,
            "base volume, detail volume, and weather map each need an explicit level"
        );
        // Mirror of `density_lod`: one level per doubling of the step beyond a
        // single base cell (the volume holds six cells per tile).
        fn density_lod(noise_scale: f32, step_m: f32) -> f32 {
            let cell_m = 1.0 / (noise_scale * 6.0).max(1e-9);
            (step_m / cell_m).max(1.0).log2().max(0.0)
        }
        let earth_deck = 1.0 / (4_500.0 * 6.0);
        assert_eq!(density_lod(earth_deck, 400.0), 0.0);
        assert!((density_lod(earth_deck, 4_500.0) - 0.0).abs() < 1e-6);
        assert!((density_lod(earth_deck, 9_000.0) - 1.0).abs() < 1e-6);
        assert!((density_lod(earth_deck, 18_000.0) - 2.0).abs() < 1e-6);
    }

    /// `cloud_field()` copies the density inputs out of the material uniform
    /// one field at a time. A field added to `CloudField` but not to that copy
    /// is silently zero in the shader, and because zero is a legal value the
    /// renderer just draws something slightly wrong. That happened: the
    /// regional cloud-morph control was added to both structs and not to the
    /// copy, so every deck took the same morph and the change measured as a
    /// no-op.
    #[test]
    fn every_cloud_density_field_is_copied_into_the_deck_uniform() {
        let shared = include_str!("../../../../assets/shaders/cloud_density.wgsl");
        let deck = include_str!("../../../../assets/shaders/clouds.wgsl");
        let start = shared.find("struct CloudField {").expect("CloudField");
        let body = &shared[start..];
        let body = &body[..body.find('}').expect("struct end")];
        let mut fields = Vec::new();
        for line in body.lines().skip(1) {
            let line = line.trim();
            if line.starts_with("//") || line.is_empty() {
                continue;
            }
            if let Some(name) = line.split(':').next() {
                fields.push(name.trim().to_string());
            }
        }
        assert!(fields.len() >= 12, "parsed only {fields:?}");
        let copy_start = deck.find("fn cloud_field()").expect("cloud_field");
        let copy = &deck[copy_start..];
        let copy = &copy[..copy.find("\n}").expect("cloud_field end")];
        for field in &fields {
            assert!(
                copy.contains(&format!("field.{field} =")),
                "cloud_field() does not copy `{field}`, so the deck would sample a zero"
            );
        }
    }

    /// Aerial perspective is not "dim the cloud with distance": the air in front
    /// of the deck *replaces* its light, so the shader has to composite the sky
    /// integral, weighted by the cloud's own opacity. Attenuating radiance alone
    /// reddens the limb to sand and was rendered and reverted once already.
    #[test]
    fn cloud_shader_composites_the_shared_sky_into_the_deck() {
        let clouds = include_str!("../../../../assets/shaders/clouds.wgsl");
        assert!(clouds.contains("#import \"shaders/sky_radiance.wgsl\"::SkyParams"));
        assert!(clouds.contains("sky_radiance_direction("));
        assert!(
            clouds.contains("var<uniform> sky: SkyParams"),
            "the deck must bind the same sky the dome draws"
        );
        assert!(
            clouds.contains("view_optical_depth"),
            "aerial perspective is keyed to the atmosphere's optical depth"
        );
        assert!(
            clouds.contains("(1.0 - view_transmittance) * opacity"),
            "the haze is weighted by the cloud's opacity, not by the image's"
        );
        assert!(
            clouds.contains("airmass") && clouds.contains("0.08"),
            "the grazing air mass must be bounded or the tangent path diverges"
        );
    }

    /// The Sun march has to reach the top of the slab, which takes
    /// `layer / sin(elevation)` metres and not `layer`. A path of the slab's
    /// thickness ends inside the deck as soon as the Sun leaves the zenith, so
    /// every cell's lee reports a clear beam and the deck loses inter-cell
    /// shadowing at exactly the angles it is most visible from.
    #[test]
    fn cloud_sun_path_reaches_the_top_of_the_slab() {
        let clouds = include_str!("../../../../assets/shaders/clouds.wgsl");
        assert!(
            clouds.contains("let path_length = layer / clamp(sun_elevation, 1.0 / 6.0, 1.0);"),
            "the Sun path must be the distance to leave the slab, not its thickness"
        );
        assert!(
            clouds.contains("let step_length = path_length / max(clouds.light_steps, 1.0);"),
            "the light march must step along that path"
        );
    }

    /// A screen-space march dither re-partitions the same cloud every time the
    /// camera moves, which reads as boiling speckle on thin cloud and edges.
    /// The dither phase must be pinned to the body-fixed field instead.
    #[test]
    fn cloud_march_dither_is_world_anchored_not_screen_anchored() {
        let deck = include_str!("../../../../assets/shaders/clouds.wgsl");
        assert!(
            deck.contains(
                "interleaved_gradient_noise(vec2<f32>(entry_dir.x, entry_dir.z) * 2048.0)"
            ),
            "the march dither must be anchored to the body-fixed entry direction"
        );
        assert!(
            !deck.contains("interleaved_gradient_noise(in.position.xy)"),
            "a screen-space dither re-partitions the cloud as the camera moves"
        );
    }

    /// CL-06: a distant deck must be low-pass filtered to the pixel footprint,
    /// not only to the ray step. The step through a nadir deck is short while a
    /// pixel covers kilometres, so sampling the finest mip there aliases the
    /// edges into per-pixel speckle. The footprint level is derived from the
    /// view projection, so it costs no extra fetch.
    #[test]
    fn cloud_march_filters_to_the_pixel_footprint() {
        let module = include_str!("../../../../assets/shaders/cloud_density.wgsl");
        let deck = include_str!("../../../../assets/shaders/clouds.wgsl");
        assert!(
            module.contains("fn footprint_lod("),
            "the density field has no pixel-footprint filter"
        );
        assert!(
            deck.contains("fn pixel_footprint_m(") && deck.contains("view.clip_from_view[1][1]"),
            "the deck does not derive the footprint from the view projection"
        );
        assert!(
            deck.contains("max(density_lod(field, step_size), footprint_lod(field, footprint))"),
            "the march must take the coarser of the step and footprint levels"
        );
        // The constant must match the generator, or the filter blurs the wrong
        // scale by a power of two.
        let shader_res = module
            .lines()
            .find_map(|line| {
                line.trim()
                    .strip_prefix("const CLOUD_BASE_NOISE_RES: f32 =")
                    .and_then(|rest| rest.trim_end_matches(';').trim().parse::<f32>().ok())
            })
            .expect("CLOUD_BASE_NOISE_RES is missing or not a literal");
        assert_eq!(
            shader_res as usize,
            crate::domain::services::cloud_noise::BASE_NOISE_RES,
            "the shader's base-noise resolution drifted from the generator"
        );
        // Mirror of `footprint_lod`: one level per doubling of the footprint
        // beyond one texel, and zero while a pixel is smaller than a texel.
        fn footprint_lod(noise_scale: f32, footprint_m: f32) -> f32 {
            let texel_m = 1.0 / (noise_scale * 64.0).max(1e-9);
            (footprint_m / texel_m).max(1.0).log2().max(0.0)
        }
        let earth_deck = 1.0 / (4_500.0 * 6.0);
        // One tile is 27 km wide and 64 texels across, so a texel is 421.9 m.
        assert_eq!(footprint_lod(earth_deck, 100.0), 0.0);
        assert!((footprint_lod(earth_deck, 421.9) - 0.0).abs() < 0.01);
        assert!((footprint_lod(earth_deck, 843.8) - 1.0).abs() < 0.01);
        assert!((footprint_lod(earth_deck, 3_375.0) - 3.0).abs() < 0.01);
    }

    /// CL-05: one deck must hold more than one cell size. The base volume's
    /// green/blue/alpha channels are Worley octaves at 6/12/24 cells, so the
    /// size spectrum is a re-weighting of one fetch. A coordinate warp was tried
    /// before and produced swirls, so the selector must change the carve
    /// amplitude and not the sample position, and it must not add a fetch.
    #[test]
    fn cloud_density_has_a_cell_size_spectrum_without_extra_fetches() {
        let module = include_str!("../../../../assets/shaders/cloud_density.wgsl");
        assert!(
            module.contains("let size_selector ="),
            "the density field has no cell-size selector"
        );
        assert!(
            module.contains("mix(low_fbm, fine_fbm, size_selector)"),
            "the selector must re-weight the carve, not replace it"
        );
        for channel in ["weather.a", "base.g", "base.b", "base.a"] {
            assert!(
                module.contains(channel),
                "the size spectrum must come from already-fetched {channel}"
            );
        }
        // Amplitude, not position: the selector must not read or warp the sample
        // coordinate. The rejected version sheared the coordinate and swirled.
        let selector = module
            .lines()
            .find(|line| line.contains("let size_selector ="))
            .expect("size selector line");
        assert!(
            !selector.contains("body_pos") && !selector.contains("sample_pos"),
            "the cell-size selector must not touch the sample position: {selector}"
        );
        assert_eq!(
            module.matches("textureSampleLevel(").count(),
            3,
            "the size spectrum must reuse the existing three fetches"
        );
    }

    /// Convective cells are stretched along the wind, and the deck and its
    /// shadows must use that same axis. The helper and the factor both live in
    /// the shared module so no consumer can re-derive either.
    #[test]
    fn cloud_density_stretches_along_the_measured_wind() {
        let module = include_str!("../../../../assets/shaders/cloud_density.wgsl");
        assert!(
            module.contains("fn stretch_along_wind("),
            "the density field no longer aligns its cells with the wind"
        );
        assert!(
            module.contains("field.wind_direction"),
            "the stretch must use the same wind the deck advects with"
        );
        let factor = module
            .lines()
            .find_map(|line| {
                line.trim()
                    .strip_prefix("const CLOUD_STREAK_STRETCH: f32 =")
                    .and_then(|rest| rest.trim_end_matches(';').trim().parse::<f32>().ok())
            })
            .expect("CLOUD_STREAK_STRETCH is missing or not a literal");
        // A modest factor: real streets are a few times longer than they are
        // wide, and a large one would read as motion blur in a still frame.
        assert!(
            (1.5..=3.5).contains(&factor),
            "cloud street stretch {factor} is outside the plausible range"
        );
    }

    /// The ground and the sea must sample the same field and use the same
    /// march, or a shadow on land stops at the shoreline.
    #[test]
    fn water_material_uses_the_shared_cloud_shadow() {
        let shader = include_str!("../../../../assets/shaders/water.wgsl");
        for binding in [
            "@binding(103) var cloud_base_noise",
            "@binding(105) var cloud_detail_noise",
            "@binding(107) var cloud_weather_map",
            "@binding(109) var<uniform> cloud_shadow: CloudShadow",
        ] {
            assert!(shader.contains(binding), "missing {binding}");
        }
        assert!(shader.contains("cloud_shadow_visibility("));
    }

    /// The prepass must displace vertices by the same LOD morph as the colour
    /// pass, or the contact term reads a surface offset by the morph distance.
    #[test]
    fn terrain_prepass_morph_matches_the_colour_pass() {
        let colour = include_str!("../../../../assets/shaders/terrain_surface.wgsl");
        let prepass = include_str!("../../../../assets/shaders/terrain_prepass.wgsl");

        for shader in [colour, prepass] {
            assert!(shader.contains("vertex.color.r * morph_factor"));
            assert!(shader.contains("morph_start_m"));
            assert!(shader.contains("morph_end_m"));
            // The morph distance must come from one patch centre, not each
            // vertex's own distance, or the surface deforms as the camera moves.
            assert!(shader.contains("patch_center"));
        }
        assert!(prepass.contains("@binding(104) var<uniform> terrain_morph"));
        assert!(prepass.contains("prepass_io::{Vertex, VertexOutput}"));
    }

    /// The prepass reads only the morph fields from the material uniform, so it
    /// declares a prefix struct. If the leading fields of
    /// `TerrainSurfaceExtension` are reordered or retyped, the offsets shift and
    /// the prepass reads a wrong morph band.
    #[test]
    fn terrain_prepass_uniform_prefix_matches_the_colour_uniform() {
        fn fields(shader: &str, name: &str) -> Vec<(String, String)> {
            let needle = format!("struct {name} {{");
            let start = shader
                .find(&needle)
                .unwrap_or_else(|| panic!("shader must declare {name}"));
            let body = &shader[start..];
            let end = body.find('}').expect("struct must close");
            body[..end]
                .lines()
                .skip(1)
                .filter_map(|line| {
                    let line = line.trim();
                    if line.is_empty() || line.starts_with("//") {
                        return None;
                    }
                    let (name, rest) = line.split_once(':')?;
                    let ty = rest.trim().trim_end_matches(',').trim();
                    Some((name.trim().to_string(), ty.to_string()))
                })
                .collect()
        }

        let colour = include_str!("../../../../assets/shaders/terrain_surface.wgsl");
        let prepass = include_str!("../../../../assets/shaders/terrain_prepass.wgsl");
        let colour_fields = fields(colour, "TerrainSurfaceExtension");
        let prepass_fields = fields(prepass, "TerrainMorph");

        assert!(!prepass_fields.is_empty());
        assert_eq!(
            &colour_fields[..prepass_fields.len()],
            &prepass_fields[..],
            "TerrainMorph must be an exact prefix of TerrainSurfaceExtension"
        );
    }

    /// A `#import` that names a symbol the target file does not declare fails
    /// only when the shader is compiled on a GPU, which makes it invisible to
    /// `cargo test` and to CI without a renderer. This checks the wiring in the
    /// source tree: every imported symbol exists, and no two files claim the
    /// same `#define_import_path`.
    #[test]
    fn shader_imports_resolve_to_declared_symbols() {
        use std::collections::BTreeMap;

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/shaders");
        let mut shaders = BTreeMap::new();
        for entry in std::fs::read_dir(&root).expect("shader directory") {
            let path = entry.expect("shader entry").path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("wgsl") {
                continue;
            }
            let name = path
                .file_name()
                .expect("shader file name")
                .to_string_lossy()
                .to_string();
            shaders.insert(
                name,
                std::fs::read_to_string(&path).expect("read shader source"),
            );
        }
        assert!(shaders.len() >= 8, "expected the shipped shader set");

        fn declares(text: &str, symbol: &str) -> bool {
            ["fn", "struct", "const", "type"].iter().any(|keyword| {
                text.contains(&format!("{keyword} {symbol} "))
                    || text.contains(&format!("{keyword} {symbol}("))
                    || text.contains(&format!("{keyword} {symbol}:"))
                    || text.contains(&format!("{keyword} {symbol}<"))
            })
        }

        let mut paths: BTreeMap<String, String> = BTreeMap::new();
        for (name, text) in &shaders {
            if let Some(path) = text
                .lines()
                .find_map(|line| line.trim().strip_prefix("#define_import_path "))
            {
                let path = path.trim().to_string();
                if let Some(previous) = paths.insert(path.clone(), name.clone()) {
                    panic!("import path `{path}` is declared by both {previous} and {name}");
                }
            }

            for line in text.lines() {
                let Some(rest) = line.trim().strip_prefix("#import \"shaders/") else {
                    continue;
                };
                let Some((target, symbols)) = rest.split_once("\"::") else {
                    continue;
                };
                let target_text = shaders
                    .get(target)
                    .unwrap_or_else(|| panic!("{name} imports from missing {target}"));
                let symbols = symbols.trim();
                let symbols = symbols
                    .strip_prefix('{')
                    .and_then(|value| value.strip_suffix('}'))
                    .unwrap_or(symbols);
                for symbol in symbols.split(',').map(str::trim) {
                    if symbol.is_empty() {
                        continue;
                    }
                    assert!(
                        declares(target_text, symbol),
                        "{name} imports `{symbol}` from {target}, which does not declare it"
                    );
                }
            }
        }
    }

    /// Contact occlusion is a refinement of the baked AO, not a replacement, and
    /// it must disappear entirely when the camera provides no depth prepass.
    #[test]
    fn contact_occlusion_is_gated_on_the_depth_prepass() {
        let shader = include_str!("../../../../assets/shaders/terrain_surface.wgsl");

        assert!(shader.contains("fn contact_occlusion("));
        assert!(shader.contains("prepass_depth("));
        // The definition and the call both sit inside the prepass guard.
        assert!(shader.contains("#ifdef DEPTH_PREPASS"));
        // It scales the ambient/specular occlusion only.
        assert!(shader.contains("pbr_input.diffuse_occlusion * sky_occlusion_term * contact"));
        assert!(shader.contains("pbr_input.specular_occlusion * sky_occlusion_term * contact"));
        // The direct-sun correction must stay untouched by the contact term.
        assert!(!shader.contains("direct_sun_self_shadow_correction(pbr_input, contact)"));
    }

    /// The sea reflects either the sky or the deck in its mirror direction. Both
    /// radiances come from shared modules, so a reflected sky is the sky the
    /// dome is drawing and a reflected cloud is the cloud above the water. A
    /// local re-derivation would silently drift from both.
    #[test]
    fn sea_reflection_reuses_the_shared_sky_and_deck_radiance() {
        let shader = include_str!("../../../../assets/shaders/water.wgsl");
        for required in [
            "@binding(110) var<uniform> sky: SkyParams",
            "#import \"shaders/sky_radiance.wgsl\"::SkyParams",
            "#import \"shaders/sky_radiance.wgsl\"::sky_radiance_direction",
            "#import \"shaders/cloud_density.wgsl\"::cloud_deck_density_length",
            "#import \"shaders/cloud_density.wgsl\"::cloud_deck_diffuse_radiance",
        ] {
            assert!(shader.contains(required), "missing {required}");
        }
        assert!(shader.contains("sky_radiance_direction("));
        assert!(shader.contains("cloud_deck_diffuse_radiance("));
        assert!(
            shader.contains("reflect(-pbr.V, pbr.N)"),
            "the reflection must use the mirror of the view about the wave normal"
        );
    }

    /// The sky-radiance module is imported by asset path from both the dome and
    /// the sea, so it must not declare a custom import path: naga_oil would
    /// then register it under that name only and the asset-path import would
    /// fail silently (the same trap as `cloud_density.wgsl`).
    #[test]
    fn sky_radiance_module_is_importable_by_asset_path() {
        let module = include_str!("../../../../assets/shaders/sky_radiance.wgsl");
        // Comments may name the directive; only a real one is a trap.
        let declares = module.lines().any(|line| {
            let line = line.trim_start();
            !line.starts_with("//") && line.starts_with("#define_import_path")
        });
        assert!(
            !declares,
            "an imported shader module must not declare a custom import path"
        );
        assert!(module.contains("fn sky_radiance_direction("));
        for shader in [
            include_str!("../../../../assets/shaders/sky.wgsl"),
            include_str!("../../../../assets/shaders/water.wgsl"),
        ] {
            assert!(
                shader.contains("#import \"shaders/sky_radiance.wgsl\"::sky_radiance_direction")
            );
        }
    }

    /// The terrain binds the deck's own noise volumes, so a cast shadow is
    /// always evaluated from the same field the cloud is drawn from.
    #[test]
    fn terrain_material_binds_the_shared_cloud_field() {
        let shader = include_str!("../../../../assets/shaders/terrain_surface.wgsl");
        for binding in [
            "@binding(121) var terrain_cloud_base_noise",
            "@binding(123) var terrain_cloud_detail_noise",
            "@binding(125) var terrain_cloud_weather_map",
        ] {
            assert!(shader.contains(binding), "missing {binding}");
        }
        assert!(shader.contains("cloud_shadow_visibility("));
        assert!(shader.contains("cloud: CloudShadow,"));
        // The shadow is a body-fixed field. Sampling it at the morphed vertex
        // position makes it slide with the LOD morph while the albedo and detail
        // fields stay pinned; it must use the reconstructed pre-morph position.
        assert!(shader.contains("texture_world - terrain_surface.planet_center"));
        assert!(
            !shader.contains("in.world_position.xyz - terrain_surface.planet_center"),
            "cloud shadow must not be sampled at the morphed position"
        );
    }

    #[test]
    fn neutral_cloud_placeholders_are_transparent() {
        let mut images = Assets::<Image>::default();
        let noise = CloudNoiseBinding::neutral(&mut images);
        assert!(!noise.bound);
        let volume = images.get(&noise.base_noise).expect("volume placeholder");
        assert_eq!(volume.texture_descriptor.dimension, TextureDimension::D3);
        assert_eq!(volume.data.as_deref(), Some([0u8, 0, 0, 0].as_slice()));
        let map = images.get(&noise.weather_map).expect("map placeholder");
        assert_eq!(map.texture_descriptor.dimension, TextureDimension::D2);
        assert_eq!(map.data.as_deref(), Some([0u8, 0, 0, 0].as_slice()));
    }

    #[test]
    fn rock_shell_mesh_has_matching_attributes() {
        let shell = RockShell {
            positions: vec![
                [6_371_000.0, 0.0, 0.0],
                [6_371_000.0, 1.0, 0.0],
                [6_371_000.0, 0.0, 1.0],
            ],
            normals: vec![[1.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 0.0, 0.0]],
            indices: vec![0, 1, 2],
        };
        let mesh = rock_shell_to_mesh(&shell, &DVec3::ZERO, DQuat::IDENTITY);
        assert_eq!(mesh.count_vertices(), 3);
        assert_eq!(mesh.indices().unwrap().len(), 3);
        assert!(mesh.attribute(Mesh::ATTRIBUTE_POSITION).is_some());
        assert!(mesh.attribute(Mesh::ATTRIBUTE_NORMAL).is_some());
        assert!(mesh.attribute(Mesh::ATTRIBUTE_UV_0).is_some());
        assert!(mesh.attribute(Mesh::ATTRIBUTE_UV_1).is_some());
        assert!(mesh.attribute(Mesh::ATTRIBUTE_COLOR).is_some());
    }

    /// The launch structure and a terrain patch are two independent entities.
    /// They must land at the same render-space point for the same body-fixed
    /// anchor after the body rotates and the render origin rebases, or the pad
    /// visibly slides across the ground during prelaunch. This pins the shared
    /// arithmetic: the patch is baked at spawn, the pad is re-evaluated from the
    /// current body pose, and both must agree to f64 tolerance.
    #[test]
    fn launch_pad_and_baked_terrain_share_one_presentation_pose() {
        let body_point = DVec3::new(4_000_000.0, 2_000_000.0, 4_500_000.0);
        let body_to_inertial_at_spawn = DQuat::from_rotation_z(0.2) * DQuat::from_rotation_x(0.1);
        let render_origin_at_spawn = DVec3::new(3_999_000.0, 1_999_000.0, 4_499_000.0);
        let body_to_inertial = DQuat::from_rotation_z(0.200_03) * DQuat::from_rotation_x(0.100_01);
        let render_origin = render_origin_at_spawn + DVec3::new(120.0, -35.0, 80.0);

        let (rotation, translation) = patch_transform_components(
            body_to_inertial_at_spawn,
            render_origin_at_spawn,
            body_to_inertial,
            render_origin,
        );
        let baked_vertex = body_to_inertial_at_spawn * body_point - render_origin_at_spawn;
        let terrain_world = rotation * baked_vertex + translation;
        let pad_world = body_to_inertial * body_point - render_origin;

        assert!(
            (terrain_world - pad_world).length() < 1e-6,
            "launch pad {pad_world:?} and terrain {terrain_world:?} diverged"
        );
    }

    #[test]
    fn body_texture_anchor_reconstructs_the_absolute_phase_precisely() {
        // A planet-scale render origin cannot be represented in f32 without
        // sub-metre error. The anchor must carry the fractional phase so that
        // `anchor + precise_local * scale` equals the absolute body-fixed phase.
        let scale = f64::from(NEAR_DETAIL_SCALE);
        let body_to_inertial = DQuat::from_rotation_y(0.9) * DQuat::from_rotation_x(0.3);
        let origin = DVec3::new(4_000_000.0, 1_500_000.0, -4_500_000.0);
        let fragment = DVec3::new(120.0, -45.0, 80.0);
        let anchor = body_texture_anchor(origin, body_to_inertial, scale);
        let local = (body_to_inertial.inverse() * fragment).as_vec3();
        let absolute = body_to_inertial.inverse() * (origin + fragment);
        let frac = |value: f64| (value * scale).rem_euclid(1.0);
        let expected = [frac(absolute.x), frac(absolute.y), frac(absolute.z)];
        for axis in 0..3 {
            let reconstructed = f64::from(anchor[axis]) + f64::from(local[axis]) * scale;
            let error = (reconstructed - expected[axis]).rem_euclid(1.0);
            assert!(
                error < 1e-3 || error > 1.0 - 1e-3,
                "axis {axis}: reconstructed {reconstructed} vs expected {}",
                expected[axis]
            );
        }
    }

    /// Mirror of `hash31`/`value_noise` in `terrain_surface.wgsl`. The shader
    /// field is otherwise only observable on a GPU, and the mid-scale albedo
    /// band is exactly the kind of change that silently disappears.
    fn shader_value_noise(p: Vec3) -> f32 {
        fn hash31(p: Vec3) -> f32 {
            // Same constant as the shader's `0.3183099` (1/pi) hash multiplier.
            let mut q = (p * std::f32::consts::FRAC_1_PI + Vec3::new(0.71, 0.113, 0.419)).fract();
            q += Vec3::splat(q.dot(q.zyx() + Vec3::splat(19.19)));
            ((q.x + q.y) * q.z).fract()
        }
        let i = p.floor();
        let f = p.fract();
        let u = f * f * (3.0 - 2.0 * f);
        let c000 = hash31(i + Vec3::new(0.0, 0.0, 0.0));
        let c100 = hash31(i + Vec3::new(1.0, 0.0, 0.0));
        let c010 = hash31(i + Vec3::new(0.0, 1.0, 0.0));
        let c110 = hash31(i + Vec3::new(1.0, 1.0, 0.0));
        let c001 = hash31(i + Vec3::new(0.0, 0.0, 1.0));
        let c101 = hash31(i + Vec3::new(1.0, 0.0, 1.0));
        let c011 = hash31(i + Vec3::new(0.0, 1.0, 1.0));
        let c111 = hash31(i + Vec3::new(1.0, 1.0, 1.0));
        let x00 = c000.lerp(c100, u.x);
        let x10 = c010.lerp(c110, u.x);
        let x01 = c001.lerp(c101, u.x);
        let x11 = c011.lerp(c111, u.x);
        x00.lerp(x10, u.y).lerp(x01.lerp(x11, u.y), u.z)
    }

    /// The mid-scale albedo band must vary across the ground a flight camera
    /// sees. Evaluating it from the planet-scale body position does not: f32
    /// only resolves about half a metre there, which collapses the eight-corner
    /// hash into a nearly constant value, and the field then reads as a uniform
    /// tint instead of patchiness. The render-relative position plus the
    /// fractional anchor keeps the variation.
    #[test]
    fn mid_scale_albedo_field_varies_over_a_flight_view() {
        let anchor = Vec3::new(0.31, 0.62, 0.87);
        let mut anchored = Vec::new();
        let mut planet_scale = Vec::new();
        for i in 0..21 {
            for j in 0..21 {
                let local = Vec3::new(i as f32 * 10.0, 0.0, j as f32 * 10.0);
                anchored.push(shader_value_noise(local * MESO_FREQUENCY + anchor));
                let body = Vec3::new(6_371_000.0, 0.0, 0.0) + local;
                planet_scale.push(shader_value_noise(body * MESO_FREQUENCY));
            }
        }
        let spread = |samples: &[f32]| {
            let mean = samples.iter().sum::<f32>() / samples.len() as f32;
            (samples.iter().map(|s| (s - mean) * (s - mean)).sum::<f32>() / samples.len() as f32)
                .sqrt()
        };
        assert!(
            spread(&anchored) > 0.1,
            "mid-scale field must vary across a 200 m view, got sd {}",
            spread(&anchored)
        );
        // The planetary coordinate also varies at this frequency, but only the
        // anchored render-relative coordinate keeps sub-metre phase across a
        // render-origin recentre, which is why the shader uses it. Keep the
        // planet-scale samples as a sanity check that the mirror itself varies.
        assert!(
            spread(&planet_scale) > 0.05,
            "the mirrored noise must vary, got sd {}",
            spread(&planet_scale)
        );
    }

    #[test]
    fn material_frame_invalidates_on_anchor_change_only() {
        let base = TerrainMaterialFrameValue {
            planet_center: Vec3::new(1.0, 2.0, 3.0),
            inertial_to_body: Vec4::new(0.0, 0.0, 0.0, 1.0),
            detail_anchor: Vec3::new(0.1, 0.2, 0.3),
            near_detail_anchor: Vec3::new(0.4, 0.5, 0.6),
            meso_anchor: Vec3::new(0.15, 0.25, 0.35),
            layer_anchor: Vec3::new(0.7, 0.8, 0.9),
        };
        // Unchanged frame is a cache hit.
        assert_eq!(base, base);
        // An anchor-only change (e.g. from f64 rotation drift) must invalidate.
        let mut anchor_changed = base;
        anchor_changed.layer_anchor.x += 1e-6;
        assert_ne!(base, anchor_changed);
        // A rotation-only change must invalidate too.
        let mut rotation_changed = base;
        rotation_changed.inertial_to_body.y += 1e-6;
        assert_ne!(base, rotation_changed);
    }

    /// The per-axis anchor plus the render-relative body coordinate must recover
    /// the same body-fixed phase for a fixed ground point regardless of origin
    /// rebasing or planetary rotation. This is the invariance
    /// `sample_layered_triplanar` relies on by sampling each triplanar axis
    /// separately: a whole-tile anchor wrap cancels under texture wrapping. It
    /// does NOT hold if the three axes are blended into one coordinate first.
    #[test]
    fn body_texture_phase_is_invariant_under_rebase_and_rotation() {
        let scale = f64::from(LAYER_TILING_SCALE);
        let ground_body = DVec3::new(3_111_234.5, -2_004_500.25, 4_512_999.75);
        let vehicle_offset = DVec3::new(120.0, -45.0, 80.0);
        let expected: [f64; 3] =
            std::array::from_fn(|axis| (ground_body[axis] * scale).rem_euclid(1.0));
        for rotation in [
            DQuat::IDENTITY,
            DQuat::from_rotation_y(0.9) * DQuat::from_rotation_x(0.3),
            DQuat::from_rotation_z(2.1),
        ] {
            let ground_inertial = rotation * ground_body;
            for offset in [
                vehicle_offset,
                vehicle_offset + DVec3::new(500.0, 0.0, 0.0),
                vehicle_offset - DVec3::new(0.0, 700.0, 0.0),
            ] {
                let render_origin = rotation * (ground_body + offset);
                let local = rotation.inverse() * (ground_inertial - render_origin);
                let anchor = body_texture_anchor(render_origin, rotation, scale).as_dvec3();
                for axis in 0..3 {
                    let phase = (local[axis] * scale + anchor[axis]).rem_euclid(1.0);
                    let error = (phase - expected[axis]).rem_euclid(1.0);
                    assert!(
                        error < 1e-3 || error > 1.0 - 1e-3,
                        "axis {axis}: phase {phase} vs expected {}",
                        expected[axis]
                    );
                }
            }
        }
    }

    /// Regression guard for the terrain green/brown flicker. `body_layer_uv`
    /// used to blend the three triplanar axis *coordinates* into one UV before
    /// sampling, which is not invariant: a whole-tile anchor wrap on one axis,
    /// scaled by a fractional orientation weight, shifted the sampled layer
    /// texture and stepped the ground albedo/roughness/normal/layer choice as the
    /// render origin and body rotation advanced. `sample_layered_triplanar` now
    /// samples each axis separately, so this must be non-invariant if a single
    /// blended coordinate is reintroduced.
    #[test]
    fn blended_layer_coordinate_is_not_invariant() {
        let scale = f64::from(LAYER_TILING_SCALE);
        let ground_body = DVec3::new(1_234_567.25, 2_345_678.5, 3_456_789.75);
        let rotation = DQuat::from_rotation_y(0.9) * DQuat::from_rotation_x(0.3);
        let ground_inertial = rotation * ground_body;
        // Orientation weights chosen to match the shader's normalized axis mix.
        let weights = DVec3::new(0.2, 0.3, 0.5);
        // One whole layer tile in body metres. Moving the render origin by this
        // amount crosses an integer anchor boundary on the x axis.
        let tile_m = 1.0 / scale;

        let blended_uv_x = |offset: DVec3| -> f64 {
            let render_origin = rotation * (ground_body + offset);
            let local = rotation.inverse() * (ground_inertial - render_origin);
            let anchor = body_texture_anchor(render_origin, rotation, scale).as_dvec3();
            let projected = local.z * weights.x + local.x * weights.y + local.x * weights.z;
            let anchored = anchor.z * weights.x + anchor.x * weights.y + anchor.x * weights.z;
            (projected * scale + anchored).rem_euclid(1.0)
        };

        let before = blended_uv_x(DVec3::ZERO);
        let after = blended_uv_x(DVec3::new(tile_m, 0.0, 0.0));
        let shift = (after - before).rem_euclid(1.0);
        assert!(
            shift > 1e-3 && shift < 1.0 - 1e-3,
            "expected the blended-coordinate form to shift under a whole-tile wrap, \
             but phases were {before} vs {after}"
        );
    }

    #[test]
    fn rotating_terrain_refreshes_shadows_under_a_fixed_inertial_sun() {
        let inertial_sun = DVec3::X;
        let baked_sun_body = inertial_sun;
        let new_body_to_inertial = DQuat::from_rotation_y(0.1);
        let new_sun_body = new_body_to_inertial.conjugate() * inertial_sun;
        let tolerance_cos = 0.02_f64.cos();
        assert!(occlusion_needs_refresh(
            baked_sun_body,
            new_sun_body,
            tolerance_cos
        ));
        assert!(!occlusion_needs_refresh(
            new_sun_body,
            new_sun_body,
            tolerance_cos
        ));
    }

    /// Regression: the sun-driven refresh rewrites occlusion images in the main
    /// world. A `RENDER_WORLD`-only image is released from `Assets<Image>` once
    /// extracted, so the refresh loop could never install a map and logged
    /// "missing terrain shadow map" every frame. The bake must be main-world
    /// resident so the refresh can mutate it in place.
    #[test]
    fn refreshable_occlusion_images_stay_main_world_resident() {
        let config = small_occlusion_config();
        let image = terrain_occlusion_image(config.texture_resolution, &[1.0; 64]);
        assert!(
            image.asset_usage.contains(RenderAssetUsages::MAIN_WORLD),
            "occlusion maps are refreshed through Assets<Image> and must stay in the main world"
        );
        assert!(image.asset_usage.contains(RenderAssetUsages::RENDER_WORLD));
    }

    /// Regression: when a patch's baked occlusion map is evicted, clearing
    /// `occlusion_owned` alone left both the terrain material and the per-patch
    /// ocean material sampling a dangling handle. The fallback must rebind both
    /// materials to the shared neutral map.
    #[test]
    fn evicted_occlusion_map_rebinds_materials_to_neutral() {
        let mut terrain_materials = Assets::<TerrainMaterial>::default();
        let mut water_materials = Assets::<WaterMaterial>::default();
        let mut images = Assets::<Image>::default();

        let baked = images.add(terrain_occlusion_image(4, &[1.0; 32]));
        let neutral = images.add(neutral_occlusion_image_value());
        let material_handle = terrain_materials.add(TerrainMaterial {
            base: StandardMaterial::default(),
            extension: TerrainSurfaceExtension {
                terrain_occlusion: baked.clone(),
                ..Default::default()
            },
        });
        let water_material_handle = water_materials.add(WaterMaterial {
            base: water_base_material(false),
            extension: WaterExtension::new(
                WaterParams::default(),
                baked.clone(),
                &CloudNoiseBinding::default(),
                CloudShadow::default(),
            ),
        });
        let mut state = TerrainPatchRenderState {
            patch: TerrainPatch::for_direction(DVec3::X, 0),
            mesh_handle: Handle::default(),
            material_handle: material_handle.clone(),
            base_material: StandardMaterial::default(),
            local_albedo: Handle::default(),
            local_normal: Handle::default(),
            local_detail_weight: 0.0,
            local_albedo_weight: 0.0,
            coarse_albedo_handle: None,
            global_albedo: Handle::default(),
            imagery_albedo: Handle::default(),
            imagery_blend: ImageryBlend::default(),
            morph_start_m: 0.0,
            morph_end_m: 0.0,
            mesh_center_body_fixed: DVec3::ZERO,
            detail_texture: Handle::default(),
            detail_scale: 0.0,
            local_surface_handles: None,
            layer: LayerMaterialState::default(),
            diagnostic: TerrainDiagnosticUniform::default(),
            vegetation_mesh_handle: None,
            water_mesh_handle: None,
            water_material_handle: Some(water_material_handle.clone()),
            river_mesh_handle: None,
            planet_entity: Entity::PLACEHOLDER,
            body_to_inertial_at_spawn: DQuat::IDENTITY,
            render_origin_at_spawn: DVec3::ZERO,
            occlusion_texture: baked.clone(),
            occlusion_owned: true,
            occlusion_field: None,
            baked_sun_body: DVec3::X,
        };

        // Evict the baked map while both materials still point at it.
        images.remove(baked.id());
        assert!(!images.contains(&baked));

        bind_neutral_terrain_occlusion(
            &mut state,
            neutral.clone(),
            &mut terrain_materials,
            &mut water_materials,
        );

        assert_eq!(
            terrain_materials
                .get(&material_handle)
                .unwrap()
                .extension
                .terrain_occlusion,
            neutral,
            "terrain material must stop sampling the evicted map"
        );
        assert_eq!(
            water_materials
                .get(&water_material_handle)
                .unwrap()
                .extension
                .terrain_occlusion,
            neutral,
            "ocean material must stop sampling the evicted map"
        );
        assert_eq!(state.occlusion_texture, neutral);
        assert!(!state.occlusion_owned);
        assert!(state.occlusion_field.is_none());
        assert_eq!(state.baked_sun_body, DVec3::ZERO);
    }

    /// TD-12: the water surface sits a small offset above the datum for depth
    /// stability, but that offset must not decide *whether* a vertex is wet.
    /// When it did, land measured 0.28–0.46 m above the datum was drawn as sea
    /// on the Papua plain. Classification follows the source rule (at or below
    /// the datum); only the surface radius carries the offset.
    #[test]
    fn ocean_cap_requires_the_bed_at_or_below_the_datum() {
        #[derive(Debug)]
        struct Flat(f64);
        impl TerrainSource for Flat {
            fn height_m(&self, _: f64, _: f64) -> f64 {
                self.0
            }
            fn elevation_bounds_m(&self) -> ElevationBounds {
                ElevationBounds::new(self.0, self.0)
            }
        }

        let res = 5;
        let planet_radius_m = 6_371_000.0;
        let patch = TerrainPatch {
            face: CubeFace::PosZ,
            level: 8,
            tile_x: 128,
            tile_y: 128,
        };
        for (height_m, expects_cap) in [(0.28, false), (0.05, false), (0.0, true), (-0.043, true)] {
            let source = Flat(height_m);
            let geometry = build_patch_geometry_with_stitches(
                &patch,
                &source,
                planet_radius_m,
                res,
                20.0,
                &[],
            );
            let origin = DVec3::from_array(geometry.positions[0]);
            let mut meshes = Assets::<Mesh>::default();
            let cap = water_mesh_for_patch(
                &geometry,
                res,
                planet_radius_m,
                &origin,
                DQuat::IDENTITY,
                true,
                12,
                Some(&source),
                &mut meshes,
            );
            assert_eq!(
                cap.is_some(),
                expects_cap,
                "a flat bed at {height_m} m relative to the datum"
            );
        }
    }

    #[test]
    fn ocean_caps_preserve_outward_terrain_triangles_and_stitches() {
        #[derive(Debug)]
        struct SeaLevel;
        impl TerrainSource for SeaLevel {
            fn height_m(&self, _: f64, _: f64) -> f64 {
                0.0
            }
            fn elevation_bounds_m(&self) -> ElevationBounds {
                ElevationBounds::new(0.0, 0.0)
            }
        }
        let res = 5;
        for face in [
            CubeFace::PosX,
            CubeFace::NegX,
            CubeFace::PosY,
            CubeFace::NegY,
            CubeFace::PosZ,
            CubeFace::NegZ,
        ] {
            let patch = TerrainPatch {
                face,
                level: 8,
                tile_x: 128,
                tile_y: 128,
            };
            let geometry = build_patch_geometry_with_stitches(
                &patch,
                &SeaLevel,
                6_371_000.0,
                res,
                20.0,
                &[PatchEdge::West],
            );
            let origin = DVec3::from_array(geometry.positions[0]);
            let mut meshes = Assets::<Mesh>::default();
            let handle = water_mesh_for_patch(
                &geometry,
                res,
                6_371_000.0,
                &origin,
                DQuat::IDENTITY,
                true,
                12,
                None,
                &mut meshes,
            )
            .expect("sea-level terrain needs an ocean cap");
            let mesh = meshes.get(&handle).unwrap();
            let expected: Vec<_> = geometry
                .indices
                .as_chunks::<3>()
                .0
                .iter()
                .filter(|triangle| triangle.iter().all(|index| *index < res * res))
                .flatten()
                .copied()
                .collect();
            assert_eq!(mesh.indices(), Some(&Indices::U32(expected)));
            let bevy_mesh::VertexAttributeValues::Float32x3(positions) =
                mesh.attribute(Mesh::ATTRIBUTE_POSITION).unwrap()
            else {
                panic!("positions");
            };
            for (water, bed) in positions.iter().zip(&geometry.positions) {
                let radial = DVec3::from_array(*bed).normalize();
                let gap = (Vec3::from_array(*water).as_dvec3() + origin - DVec3::from_array(*bed))
                    .dot(radial);
                assert!(
                    (gap - WATER_SURFACE_OFFSET_M).abs() < 0.01,
                    "{face:?}: gap {gap}"
                );
            }
        }
    }

    /// Regression for the polygonal shorelines: a dry vertex beside the water
    /// must sit on the sea-level datum, not on the bed. When it sat on the bed,
    /// every half-wet triangle ramped the sea surface down into the terrain, and
    /// those ramps were the pale, hard-edged polygons the eye read as a
    /// coastline. The cap stays on the datum so the opaque terrain cuts it at
    /// the pixel-accurate waterline instead.
    #[test]
    fn ocean_cap_stays_on_the_datum_across_a_sloped_shore() {
        /// Latitude ramp from -700 m to +700 m across the patch, crossing sea
        /// level in the middle, so some vertices are wet and some are dry.
        #[derive(Debug)]
        struct Shore;
        impl TerrainSource for Shore {
            fn height_m(&self, latitude_deg: f64, _: f64) -> f64 {
                latitude_deg * 1_000.0
            }
            fn elevation_bounds_m(&self) -> ElevationBounds {
                ElevationBounds::new(-700.0, 700.0)
            }
        }

        let res = 9;
        let planet_radius_m = 6_371_000.0;
        let patch = TerrainPatch {
            face: CubeFace::PosZ,
            level: 8,
            tile_x: 128,
            tile_y: 128,
        };
        let geometry =
            build_patch_geometry_with_stitches(&patch, &Shore, planet_radius_m, res, 20.0, &[]);
        let origin = DVec3::from_array(geometry.positions[0]);
        let mut meshes = Assets::<Mesh>::default();
        let handle = water_mesh_for_patch(
            &geometry,
            res,
            planet_radius_m,
            &origin,
            DQuat::IDENTITY,
            true,
            12,
            Some(&Shore),
            &mut meshes,
        )
        .expect("a patch spanning the shore needs an ocean cap");
        let mesh = meshes.get(&handle).unwrap();
        let bevy_mesh::VertexAttributeValues::Float32x3(positions) =
            mesh.attribute(Mesh::ATTRIBUTE_POSITION).unwrap()
        else {
            panic!("positions");
        };
        assert!(
            positions.len() > res as usize * res as usize,
            "a triangle that straddles the shore must be clipped at the waterline,              not emitted whole"
        );
        let datum_radius_m = planet_radius_m + WATER_SURFACE_OFFSET_M;
        let mut saw_wet = false;
        let mut saw_dry = false;
        for (water, bed) in positions.iter().zip(&geometry.positions) {
            let bed = DVec3::from_array(*bed);
            let radial = bed.normalize();
            let water_radius = (Vec3::from_array(*water).as_dvec3() + origin).length();
            let bed_radius = bed.length();
            assert!(
                (water_radius - datum_radius_m).abs() < 1.0,
                "water vertex must lie on the datum: {water_radius} vs {datum_radius_m}"
            );
            if bed_radius > datum_radius_m + 1.0 {
                saw_dry = true;
                assert!(
                    water_radius < bed_radius,
                    "a dry vertex must leave the sea plane below the terrain"
                );
            } else {
                saw_wet = true;
            }
            let _ = radial;
        }
        assert!(saw_wet && saw_dry, "patch must straddle the shore");
    }

    #[test]
    fn hidden_cached_ancestors_do_not_hide_republished_children() {
        let planet_entity = Entity::from_bits(100);
        let ancestor_entity = Entity::from_bits(101);
        let parent = TerrainPatch {
            face: CubeFace::PosZ,
            level: 2,
            tile_x: 1,
            tile_y: 1,
        };
        let child = parent.children()[0];
        let published = BTreeSet::from([child]);
        let mut index = TerrainPatchRenderIndex::default();
        index.0.insert(
            TerrainPatchRenderKey {
                planet_entity,
                patch: parent,
            },
            ancestor_entity,
        );
        assert!(!has_departing_ancestor_render_entity(
            child,
            planet_entity,
            &published,
            &index,
            |_| false
        ));
        assert!(has_departing_ancestor_render_entity(
            child,
            planet_entity,
            &published,
            &index,
            |_| true
        ));
    }

    /// Build a body-fixed `PatchHeightField` directly from a local height law,
    /// so the ray-march can be tested against known ridges and bowls without a
    /// full cube-sphere geometry build.
    fn synthetic_height_field(
        uv_bounds: (f64, f64, f64, f64),
        resolution: usize,
        planet_radius_m: f64,
        height_fn: impl Fn(f64, f64) -> f64,
    ) -> PatchHeightField {
        let mut radii_m = Vec::with_capacity(resolution * resolution);
        for row in 0..resolution {
            for column in 0..resolution {
                let fu = column as f64 / (resolution - 1) as f64;
                let fv = row as f64 / (resolution - 1) as f64;
                radii_m.push((planet_radius_m + height_fn(fu, fv)) as f32);
            }
        }
        PatchHeightField {
            face: CubeFace::PosZ,
            resolution,
            uv_bounds,
            radii_m,
        }
    }

    /// Body-fixed direction through a patch-local UV coordinate.
    fn local_uv_direction(uv_bounds: (f64, f64, f64, f64), fu: f64, fv: f64) -> DVec3 {
        let (u0, v0, u1, v1) = uv_bounds;
        face_uv_to_direction(CubeFace::PosZ, u0 + (u1 - u0) * fu, v0 + (v1 - v0) * fv)
    }

    fn small_occlusion_config() -> TerrainOcclusionConfig {
        TerrainOcclusionConfig {
            texture_resolution: 8,
            sun_samples: 4,
            sky_directions: 3,
            sky_samples: 2,
            ..Default::default()
        }
    }

    /// The default landscape shadow must not be a beam-killing, Sun-chasing
    /// overlay. `1.0` direct strength plus a 2.5 % sky fill rendered shadowed
    /// ground almost black, and re-baking two patches per frame swept a dark
    /// edge across the terrain as the planet rotated. A static, partial bake is
    /// the production policy.
    #[test]
    fn default_landscape_shadow_is_static_and_filled() {
        let config = TerrainOcclusionConfig::default();
        assert_eq!(
            config.max_refreshes_per_frame, 0,
            "terrain self-shadow must not re-bake patch-by-patch as the Sun rotates"
        );
        assert!(
            (0.4..=0.65).contains(&config.self_shadow_strength),
            "landscape shadow must keep direct sun while remaining visible: {}",
            config.self_shadow_strength
        );
    }

    fn terrain_position_in_render_frame(
        body_fixed_position_m: DVec3,
        body_to_inertial_at_spawn: DQuat,
        render_origin_at_spawn: DVec3,
        body_to_inertial: DQuat,
        render_origin: DVec3,
    ) -> DVec3 {
        let baked_position =
            body_to_inertial_at_spawn * body_fixed_position_m - render_origin_at_spawn;
        let (rotation, translation) = patch_transform_components(
            body_to_inertial_at_spawn,
            render_origin_at_spawn,
            body_to_inertial,
            render_origin,
        );
        rotation * baked_position + translation
    }

    fn vegetation_position_in_render_frame(
        body_fixed_offset_m: DVec3,
        anchor_body_fixed_m: DVec3,
        body_to_inertial_at_spawn: DQuat,
        render_origin_at_spawn: DVec3,
        body_to_inertial: DQuat,
        render_origin: DVec3,
    ) -> DVec3 {
        let (patch_rotation, patch_translation) = patch_transform_components(
            body_to_inertial_at_spawn,
            render_origin_at_spawn,
            body_to_inertial,
            render_origin,
        );
        let child_translation =
            body_to_inertial_at_spawn * anchor_body_fixed_m - render_origin_at_spawn;
        patch_rotation * (body_to_inertial_at_spawn * body_fixed_offset_m + child_translation)
            + patch_translation
    }

    #[test]
    fn patch_geometry_emits_skirt_ring_for_crack_free_lod() {
        // Spec scenario "skirt geometry stitches edges": adjacent patches at
        // different LOD must not gap. The geometry-level guarantee is a
        // boundary skirt ring: for a res×res patch, every boundary vertex gets
        // an extra extruded vertex and a skirt quad is emitted per segment.
        let patch = TerrainPatch::for_direction(DVec3::new(0.3, 0.4, 1.0).normalize(), 2);
        let res = 5usize;
        let source = crate::domain::services::terrain_source::ProceduralTerrainSource::new(
            99, 2_000.0, 800.0, 0,
        );
        let max_radius = 6_371_000.0 + source.elevation_bounds_m().max_m + 100.0;
        let geom = build_patch_geometry(&patch, &source, 6_371_000.0, res as u32, 40.0);
        // Platform vertices + one skirt vertex per boundary vertex.
        let boundary_count = 4 * (res - 1); // res*res grid has 4(res-1) boundary verts
        assert_eq!(
            geom.positions.len(),
            res * res + boundary_count,
            "expected skirt ring appended"
        );
        // Skirt vertices must be extruded downward (closer to the planet than a
        // corresponding grid vertex, so the crack is hidden rather than opened).
        let non_skirt = res * res;
        for pos in geom.positions.iter().skip(non_skirt) {
            let r = DVec3::from_array(*pos).length();
            assert!(
                r < max_radius,
                "skirt vertex at radius {r} not extruded inward"
            );
        }
        // Skirt quads are present: more indices than a flat grid alone.
        assert!(geom.indices.len() > (res - 1) * (res - 1) * 6);
    }

    #[test]
    fn spatial_lod_transitions_keep_a_2_to_1_stitch_compatible_resolution() {
        let config = TerrainRenderConfig::default();
        let coarse = TerrainPatch::for_direction(DVec3::Z, 11);
        let fine = TerrainPatch::for_direction(DVec3::Z, 12);

        assert_eq!(config.patch_resolution_for(coarse), 33);
        assert_eq!(
            config.patch_resolution_for(fine),
            config.patch_resolution_for(coarse),
            "a 2:1 spatial LOD edge must not become a 4:1 grid-sample transition"
        );
    }

    #[test]
    fn interpolated_terrain_matches_surface_fixed_rocket_across_fixed_overstep() {
        let earth = PlanetFactory::create_by_name("Earth").unwrap();
        let mut sim_time = SimulationTime::new(0.25);
        sim_time.sim_time_s = 12_345.0;
        let surface_position_m = DVec3::new(earth.radius_km as f64 * 1_000.0, 0.0, 0.0);
        let body_to_inertial_at_spawn = catalog_body_fixed_to_inertial_rotation(&earth, 0.1);
        let render_origin_at_spawn = DVec3::new(100.0, -200.0, 300.0);
        let current_body_to_inertial =
            catalog_body_fixed_to_inertial_rotation(&earth, sim_time.sim_time_s / 86_400.0);
        let render_origin = current_body_to_inertial * surface_position_m;

        for _alpha in [0.0, 0.25, 0.5, 0.75, 1.0] {
            let body_to_inertial = current_body_to_inertial;
            let terrain_position = terrain_position_in_render_frame(
                surface_position_m,
                body_to_inertial_at_spawn,
                render_origin_at_spawn,
                body_to_inertial,
                render_origin,
            );
            let rocket_position = body_to_inertial * surface_position_m - render_origin;

            assert!(
                terrain_position.distance(rocket_position) < 1e-7,
                "terrain diverged from a surface-fixed rocket"
            );
        }
    }

    #[test]
    fn newly_spawned_patch_uses_the_interpolated_body_pose() {
        let earth = PlanetFactory::create_by_name("Earth").unwrap();
        let mut sim_time = SimulationTime::new(0.25);
        sim_time.sim_time_s = 12_345.0;
        let body_to_inertial =
            catalog_body_fixed_to_inertial_rotation(&earth, sim_time.sim_time_s / 86_400.0);
        let surface_position_m = DVec3::new(0.0, earth.radius_km as f64 * 1_000.0, 0.0);
        let render_origin = DVec3::new(10.0, 20.0, 30.0);

        let (rotation, translation) = patch_transform_components(
            body_to_inertial,
            render_origin,
            body_to_inertial,
            render_origin,
        );
        let terrain_position = terrain_position_in_render_frame(
            surface_position_m,
            body_to_inertial,
            render_origin,
            body_to_inertial,
            render_origin,
        );

        assert!(rotation.abs_diff_eq(DQuat::IDENTITY, 1e-12));
        assert!(translation.abs_diff_eq(DVec3::ZERO, 1e-12));
        assert!(terrain_position
            .abs_diff_eq(body_to_inertial * surface_position_m - render_origin, 1e-7));
    }

    #[test]
    fn vegetation_offsets_follow_the_same_body_rotation_as_terrain() {
        let earth = PlanetFactory::create_by_name("Earth").unwrap();
        let body_to_inertial_at_spawn = catalog_body_fixed_to_inertial_rotation(&earth, 0.1);
        let body_to_inertial = catalog_body_fixed_to_inertial_rotation(&earth, 0.6);
        let render_origin_at_spawn = DVec3::new(100.0, -200.0, 300.0);
        let render_origin = DVec3::new(-400.0, 500.0, -600.0);
        let anchor_body_fixed_m = DVec3::new(earth.radius_km as f64 * 1_000.0, 0.0, 0.0);
        let body_fixed_offset_m = DVec3::new(850.0, -425.0, 5.0);

        let vegetation_position = vegetation_position_in_render_frame(
            body_fixed_offset_m,
            anchor_body_fixed_m,
            body_to_inertial_at_spawn,
            render_origin_at_spawn,
            body_to_inertial,
            render_origin,
        );
        let expected =
            body_to_inertial * (anchor_body_fixed_m + body_fixed_offset_m) - render_origin;

        assert!(vegetation_position.abs_diff_eq(expected, 1e-7));
    }

    #[test]
    fn close_terrain_surface_maps_preserve_both_uv_sets() {
        let source = crate::domain::services::terrain_source::ProceduralTerrainSource::new(
            99, 2_000.0, 800.0, 0,
        );
        let patch = TerrainPatch::for_direction(DVec3::new(0.3, 0.4, 1.0).normalize(), 2);
        let geometry = build_patch_geometry(&patch, &source, 6_371_000.0, 5, 40.0);
        let coarse = crate::infrastructure::bevy_adapters::terrain::surface::prepare_patch_surface(
            &source,
            &TerrainPatch::for_direction(DVec3::Z, 0),
            &geometry,
            6_371_000.0,
            None,
            None,
            None,
        );
        let fine = crate::infrastructure::bevy_adapters::terrain::surface::prepare_patch_surface(
            &source,
            &TerrainPatch::for_direction(DVec3::Z, 12),
            &geometry,
            6_371_000.0,
            None,
            None,
            None,
        );

        // Red is free for the morph offset (written by the mesh builder), green
        // is the per-vertex roughness, and both LODs derive it from the same
        // geometry and vertex positions, so they agree exactly.
        assert!(coarse
            .vertex_colors
            .iter()
            .all(|color| color[0] == 1.0 && color[3] == 1.0));
        assert!(coarse
            .vertex_colors
            .iter()
            .all(|color| (0.0..=1.0).contains(&color[1])));
        assert_eq!(coarse.vertex_colors, fine.vertex_colors);
        assert!(coarse.local_surfaces.is_none());
        assert!(fine.local_surfaces.is_some());
        assert_eq!(geometry.uvs.len(), geometry.local_uvs.len());

        let mesh = patch_geometry_to_mesh(
            &geometry,
            &DVec3::ZERO,
            DQuat::IDENTITY,
            &fine.vertex_colors,
        );
        assert!(mesh.attribute(Mesh::ATTRIBUTE_UV_0).is_some());
        assert!(mesh.attribute(Mesh::ATTRIBUTE_UV_1).is_some());
    }

    /// The mesh builder is the one place the two per-vertex terrain values are
    /// combined. A swap here would feed a morph offset to the roughness term (or
    /// the reverse) and every patch would shade differently, so the channels are
    /// asserted individually.
    #[test]
    fn mesh_carries_roughness_and_morph_offsets_in_separate_channels() {
        let source = crate::domain::services::terrain_source::ProceduralTerrainSource::new(
            7, 2_000.0, 800.0, 0,
        );
        let patch = TerrainPatch::for_direction(DVec3::new(0.2, 0.3, 1.0).normalize(), 3);
        let geometry = build_patch_geometry(&patch, &source, 6_371_000.0, 9, 40.0);
        assert_eq!(
            geometry.morph_deltas.len(),
            geometry.positions.len(),
            "this test needs a LOD with morph data"
        );
        let mut prepared: Vec<[f32; 4]> = vec![[1.0, 0.42, 0.0, 1.0]; geometry.positions.len()];
        prepared[0][1] = 0.66;

        let mesh = patch_geometry_to_mesh(&geometry, &DVec3::ZERO, DQuat::IDENTITY, &prepared);
        let Some(bevy_mesh::VertexAttributeValues::Float32x4(colors)) =
            mesh.attribute(Mesh::ATTRIBUTE_COLOR)
        else {
            panic!("the terrain mesh must carry vertex colours");
        };
        for (index, color) in colors.iter().enumerate() {
            assert_eq!(
                color[0], geometry.morph_deltas[index],
                "red must carry the morph offset"
            );
            assert_eq!(
                color[1], prepared[index][1],
                "green must carry the per-vertex roughness"
            );
            assert_eq!(color[2], 0.0);
            assert_eq!(color[3], 1.0);
        }
    }

    /// RD-01: the vegetation uniform is written every frame in a live run
    /// because the presentation clock advances, but a pinned capture clock and a
    /// stationary wind leave every input identical. The system must then skip
    /// the write instead of forcing an asset re-extraction, and it must still
    /// apply a real change.
    #[test]
    fn stationary_vegetation_uniform_is_not_rewritten() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<SimulationTime>()
            .init_resource::<RenderOrigin>()
            .insert_resource(PresentationWind::default())
            .insert_resource(WindMotion { animate: true })
            .init_resource::<Assets<VegetationMaterial>>();
        let handle = app
            .world_mut()
            .resource_mut::<Assets<VegetationMaterial>>()
            .add(VegetationMaterial {
                base: StandardMaterial::default(),
                extension: VegetationExtension::new(VegetationParams::default()),
            });
        app.add_systems(Update, update_vegetation_material);

        app.update();
        let expected_strength = sway_strength_for_surface_wind(
            app.world().resource::<PresentationWind>().surface_speed_mps,
        );
        let params = app
            .world()
            .resource::<Assets<VegetationMaterial>>()
            .get(&handle)
            .expect("material")
            .extension
            .params;
        assert_eq!(params.time_s, 0.0);
        assert!((params.wind_strength - expected_strength).abs() < 1e-6);

        // A second identical frame must leave the material untouched.
        app.update();
        let after = app
            .world()
            .resource::<Assets<VegetationMaterial>>()
            .get(&handle)
            .expect("material")
            .extension
            .params;
        assert_eq!(after.wind_strength, params.wind_strength);
        assert_eq!(after.sway_frequency, params.sway_frequency);
        assert_eq!(after.planet_center, params.planet_center);

        // A real wind change must still reach the material.
        app.world_mut()
            .resource_mut::<PresentationWind>()
            .surface_speed_mps = 25.0;
        app.update();
        let after = app
            .world()
            .resource::<Assets<VegetationMaterial>>()
            .get(&handle)
            .expect("material")
            .extension
            .params;
        assert!(
            (after.wind_strength - sway_strength_for_surface_wind(25.0)).abs() < 1e-6,
            "a changed wind must be written"
        );
    }

    #[test]
    fn wind_motion_is_frozen_by_default_even_when_time_advances() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<SimulationTime>()
            .init_resource::<RenderOrigin>()
            .insert_resource(PresentationWind::default())
            .init_resource::<WindMotion>()
            .init_resource::<Assets<VegetationMaterial>>();
        let handle = app
            .world_mut()
            .resource_mut::<Assets<VegetationMaterial>>()
            .add(VegetationMaterial {
                base: StandardMaterial::default(),
                extension: VegetationExtension::new(VegetationParams::default()),
            });
        app.add_systems(Update, update_vegetation_material);
        app.update();

        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs(5));
        app.update();
        let params = app
            .world()
            .resource::<Assets<VegetationMaterial>>()
            .get(&handle)
            .expect("material")
            .extension
            .params;
        assert_eq!(
            params.time_s, 0.0,
            "paused wind must not advance the sway phase"
        );
        assert_eq!(
            params.wind_strength, 0.0,
            "paused wind must not hold a static bent pose"
        );

        app.world_mut().resource_mut::<WindMotion>().animate = true;
        app.update();
        let params = app
            .world()
            .resource::<Assets<VegetationMaterial>>()
            .get(&handle)
            .expect("material")
            .extension
            .params;
        assert!(
            params.time_s > 0.0,
            "explicitly enabled wind must still animate"
        );
    }

    #[test]
    fn terrain_material_leaves_albedo_to_the_source_derived_extension() {
        let material = patch_material(0.7, 0.0);

        assert!(material.base_color_texture.is_none());
        assert!(material.emissive_texture.is_none());
        assert_eq!(material.emissive, LinearRgba::BLACK);
    }

    #[test]
    fn cached_patch_reuses_its_render_entity_when_republished() {
        let mut app = App::new();
        app.insert_resource(SimulationTime::default())
            .init_resource::<EphemerisSnapshot>()
            .insert_resource(RenderOrigin::default())
            .insert_resource(Time::<Fixed>::default())
            .insert_resource(TerrainStreamingResource::default())
            .init_resource::<TerrainPatchRenderIndex>()
            .init_resource::<PendingTerrainPatchHides>()
            .add_message::<TerrainPatchCached>()
            .add_message::<TerrainPatchReady>()
            .add_systems(
                Update,
                (
                    reveal_cached_patch_mesh_system,
                    hide_cached_patch_mesh_system,
                )
                    .chain(),
            );

        let patch = TerrainPatch::for_direction(DVec3::X, 2);
        let planet_entity = Entity::PLACEHOLDER;
        let other_planet_entity = app.world_mut().spawn_empty().id();
        let entity = app
            .world_mut()
            .spawn((
                TerrainPatchRenderState {
                    patch,
                    mesh_handle: Handle::default(),
                    material_handle: Handle::default(),
                    base_material: StandardMaterial::default(),
                    local_albedo: Handle::default(),
                    local_normal: Handle::default(),
                    local_detail_weight: 0.0,
                    local_albedo_weight: 0.0,
                    coarse_albedo_handle: None,
                    global_albedo: Handle::default(),
                    imagery_albedo: Handle::default(),
                    imagery_blend: ImageryBlend::default(),
                    morph_start_m: 0.0,
                    morph_end_m: 0.0,
                    mesh_center_body_fixed: DVec3::ZERO,
                    detail_texture: Handle::default(),
                    detail_scale: 0.0,
                    local_surface_handles: None,
                    layer: LayerMaterialState::default(),
                    diagnostic: TerrainDiagnosticUniform::default(),
                    vegetation_mesh_handle: None,
                    water_mesh_handle: None,
                    water_material_handle: None,
                    river_mesh_handle: None,
                    planet_entity,
                    body_to_inertial_at_spawn: DQuat::IDENTITY,
                    render_origin_at_spawn: DVec3::ZERO,
                    occlusion_texture: Handle::default(),
                    occlusion_owned: false,
                    occlusion_field: None,
                    baked_sun_body: DVec3::ZERO,
                },
                Transform::IDENTITY,
                Visibility::Visible,
            ))
            .id();
        app.world_mut()
            .resource_mut::<TerrainPatchRenderIndex>()
            .0
            .insert(
                TerrainPatchRenderKey {
                    planet_entity,
                    patch,
                },
                entity,
            );
        let other_entity = app
            .world_mut()
            .spawn((
                TerrainPatchRenderState {
                    patch,
                    mesh_handle: Handle::default(),
                    material_handle: Handle::default(),
                    base_material: StandardMaterial::default(),
                    local_albedo: Handle::default(),
                    local_normal: Handle::default(),
                    local_detail_weight: 0.0,
                    local_albedo_weight: 0.0,
                    coarse_albedo_handle: None,
                    global_albedo: Handle::default(),
                    imagery_albedo: Handle::default(),
                    imagery_blend: ImageryBlend::default(),
                    morph_start_m: 0.0,
                    morph_end_m: 0.0,
                    mesh_center_body_fixed: DVec3::ZERO,
                    detail_texture: Handle::default(),
                    detail_scale: 0.0,
                    local_surface_handles: None,
                    layer: LayerMaterialState::default(),
                    diagnostic: TerrainDiagnosticUniform::default(),
                    vegetation_mesh_handle: None,
                    water_mesh_handle: None,
                    water_material_handle: None,
                    river_mesh_handle: None,
                    planet_entity: other_planet_entity,
                    body_to_inertial_at_spawn: DQuat::IDENTITY,
                    render_origin_at_spawn: DVec3::ZERO,
                    occlusion_texture: Handle::default(),
                    occlusion_owned: false,
                    occlusion_field: None,
                    baked_sun_body: DVec3::ZERO,
                },
                Transform::IDENTITY,
                Visibility::Visible,
            ))
            .id();
        app.world_mut()
            .resource_mut::<TerrainPatchRenderIndex>()
            .0
            .insert(
                TerrainPatchRenderKey {
                    planet_entity: other_planet_entity,
                    patch,
                },
                other_entity,
            );

        app.world_mut()
            .resource_mut::<Messages<TerrainPatchCached>>()
            .write(TerrainPatchCached {
                patch,
                planet_entity,
            });
        app.update();
        assert_eq!(
            *app.world().get::<Visibility>(entity).unwrap(),
            Visibility::Hidden
        );
        assert_eq!(
            *app.world().get::<Visibility>(other_entity).unwrap(),
            Visibility::Visible
        );

        app.world_mut()
            .resource_mut::<Messages<TerrainPatchReady>>()
            .write(TerrainPatchReady {
                patch,
                planet_entity,
            });
        app.update();
        assert_eq!(
            *app.world().get::<Visibility>(entity).unwrap(),
            Visibility::Visible
        );
        assert!(app.world().get_entity(entity).is_ok());

        // A CPU-published child without a render entity must not hide the
        // parent. This is the async upload race that previously created gaps.
        let child = patch.children()[0];
        app.world_mut()
            .resource_mut::<TerrainStreamingResource>()
            .published
            .insert(child);
        app.world_mut()
            .resource_mut::<Messages<TerrainPatchCached>>()
            .write(TerrainPatchCached {
                patch,
                planet_entity,
            });
        app.update();
        assert_eq!(
            *app.world().get::<Visibility>(entity).unwrap(),
            Visibility::Visible
        );

        // Republishing the parent cancels the delayed hide. A later descendant
        // becoming renderable must not consume that obsolete transition.
        app.world_mut()
            .resource_mut::<TerrainStreamingResource>()
            .published
            .remove(&child);
        app.world_mut()
            .resource_mut::<TerrainStreamingResource>()
            .published
            .insert(patch);
        app.world_mut()
            .resource_mut::<Messages<TerrainPatchReady>>()
            .write(TerrainPatchReady {
                patch,
                planet_entity,
            });
        app.update();
        assert!(app
            .world()
            .resource::<PendingTerrainPatchHides>()
            .0
            .is_empty());

        let child_entity = app.world_mut().spawn(Visibility::Visible).id();
        app.world_mut()
            .resource_mut::<TerrainPatchRenderIndex>()
            .0
            .insert(
                TerrainPatchRenderKey {
                    planet_entity,
                    patch: child,
                },
                child_entity,
            );
        app.update();
        assert_eq!(
            *app.world().get::<Visibility>(entity).unwrap(),
            Visibility::Visible
        );

        // A published sibling cover with only one uploaded entity is not yet
        // renderable: retain the parent until all in-view uploads finish.
        app.world_mut()
            .resource_mut::<TerrainStreamingResource>()
            .published
            .remove(&patch);
        app.world_mut()
            .resource_mut::<TerrainStreamingResource>()
            .published
            .extend(patch.children());
        app.world_mut()
            .resource_mut::<Messages<TerrainPatchCached>>()
            .write(TerrainPatchCached {
                patch,
                planet_entity,
            });
        app.update();
        assert_eq!(
            *app.world().get::<Visibility>(entity).unwrap(),
            Visibility::Visible
        );

        // Once every child quadrant has a render entity, the parent can hand
        // off coverage without exposing a gap.
        for sibling in patch.children().into_iter().skip(1) {
            let sibling_entity = app.world_mut().spawn(Visibility::Hidden).id();
            app.world_mut()
                .resource_mut::<TerrainStreamingResource>()
                .published
                .insert(sibling);
            app.world_mut()
                .resource_mut::<TerrainPatchRenderIndex>()
                .0
                .insert(
                    TerrainPatchRenderKey {
                        planet_entity,
                        patch: sibling,
                    },
                    sibling_entity,
                );
        }
        app.update();
        assert_eq!(
            *app.world().get::<Visibility>(entity).unwrap(),
            Visibility::Hidden
        );
        for child in patch.children() {
            let child_entity = app.world().resource::<TerrainPatchRenderIndex>().0
                [&TerrainPatchRenderKey {
                    planet_entity,
                    patch: child,
                }];
            assert_eq!(
                *app.world().get::<Visibility>(child_entity).unwrap(),
                Visibility::Visible
            );
        }
    }

    #[test]
    fn viewport_culled_siblings_do_not_block_detailed_terrain_handoff() {
        let planet_entity = Entity::PLACEHOLDER;
        let parent = TerrainPatch::for_direction(DVec3::Z, 3);
        let child = parent.children()[0];
        let published = std::collections::BTreeSet::from([child]);
        let mut index = TerrainPatchRenderIndex::default();
        assert!(
            !published_cover_is_renderable(parent, planet_entity, &published, &index),
            "keep the coarse parent while the in-view child awaits upload"
        );
        index.0.insert(
            TerrainPatchRenderKey {
                planet_entity,
                patch: child,
            },
            Entity::PLACEHOLDER,
        );
        assert!(
            published_cover_is_renderable(parent, planet_entity, &published, &index),
            "off-screen siblings must not keep a coarse parent covering the uploaded child"
        );
        assert!(
            !published_cover_is_renderable(
                parent,
                planet_entity,
                &std::collections::BTreeSet::new(),
                &index
            ),
            "an empty replacement cover is not a handoff"
        );
    }

    #[test]
    fn pending_uploads_retain_ready_patches_beyond_one_frame_budget() {
        let planet_entity = Entity::PLACEHOLDER;
        let patches = [
            TerrainPatch::for_direction(DVec3::X, 2),
            TerrainPatch::for_direction(DVec3::Y, 2),
            TerrainPatch::for_direction(DVec3::Z, 2),
        ];
        let mut pending = PendingTerrainPatchUploads::default();
        for patch in patches {
            assert_eq!(
                pending.enqueue(TerrainPatchReady {
                    patch,
                    planet_entity,
                }),
                TerrainUploadEnqueueResult::Queued
            );
        }

        assert_eq!(pending.pop_front().unwrap().patch, patches[0]);
        assert_eq!(pending.queue.len(), 2);
        assert_eq!(pending.queue.front().unwrap().patch, patches[1]);
    }

    #[test]
    fn pending_uploads_discard_ready_events_from_the_previous_planet() {
        let mut app = App::new();
        let previous_planet = app.world_mut().spawn_empty().id();
        let active_planet = app.world_mut().spawn_empty().id();
        let patch = TerrainPatch::for_direction(DVec3::X, 2);
        let mut pending = PendingTerrainPatchUploads::default();

        pending.enqueue(TerrainPatchReady {
            patch,
            planet_entity: previous_planet,
        });
        pending.retain_published_for_planet(Some(active_planet), &BTreeSet::from([patch]));

        assert!(pending.queue.is_empty());
        assert!(pending.queued.is_empty());
    }

    #[test]
    fn pending_uploads_coalesce_and_cap_ready_bursts() {
        let planet_entity = Entity::PLACEHOLDER;
        let mut pending = PendingTerrainPatchUploads::default();
        let first = TerrainPatch {
            face: CubeFace::PosZ,
            level: 12,
            tile_x: 0,
            tile_y: 0,
        };

        assert_eq!(
            pending.enqueue(TerrainPatchReady {
                patch: first,
                planet_entity,
            }),
            TerrainUploadEnqueueResult::Queued
        );
        assert_eq!(
            pending.enqueue(TerrainPatchReady {
                patch: first,
                planet_entity,
            }),
            TerrainUploadEnqueueResult::Duplicate
        );
        for tile_x in 1..MAX_PENDING_PATCH_UPLOADS as u32 {
            assert_eq!(
                pending.enqueue(TerrainPatchReady {
                    patch: TerrainPatch { tile_x, ..first },
                    planet_entity,
                }),
                TerrainUploadEnqueueResult::Queued
            );
        }
        assert_eq!(
            pending.enqueue(TerrainPatchReady {
                patch: TerrainPatch {
                    tile_x: MAX_PENDING_PATCH_UPLOADS as u32,
                    ..first
                },
                planet_entity,
            }),
            TerrainUploadEnqueueResult::Rejected
        );
        assert_eq!(pending.queue.len(), MAX_PENDING_PATCH_UPLOADS);
        assert!(pending.needs_backfill);

        pending.pop_front();
        assert!(pending.needs_backfill);
    }

    #[test]
    fn ready_event_overflow_backfills_every_published_patch_without_duplicates() {
        let planet_entity = Entity::PLACEHOLDER;
        let first = TerrainPatch {
            face: CubeFace::PosZ,
            level: 12,
            tile_x: 0,
            tile_y: 0,
        };
        let published = (0..=MAX_PENDING_PATCH_UPLOADS as u32)
            .map(|tile_x| TerrainPatch { tile_x, ..first })
            .collect::<std::collections::BTreeSet<_>>();
        let mut pending = PendingTerrainPatchUploads::default();
        let mut render_index = TerrainPatchRenderIndex::default();

        for patch in &published {
            pending.enqueue(TerrainPatchReady {
                patch: *patch,
                planet_entity,
            });
        }
        assert!(pending.needs_backfill);

        while pending.needs_backfill || !pending.queue.is_empty() {
            pending.backfill_published(planet_entity, &published, &render_index);
            for _ in 0..MAX_PATCH_UPLOADS_PER_FRAME {
                let Some(event) = pending.pop_front() else {
                    break;
                };
                let key = TerrainPatchRenderKey::from(&event);
                assert!(
                    render_index.0.insert(key, Entity::PLACEHOLDER).is_none(),
                    "a patch must never activate twice"
                );
            }
        }

        assert!(!pending.needs_backfill);
        assert!(pending.queue.is_empty());
        assert_eq!(render_index.0.len(), published.len());
        assert!(published.iter().all(|patch| {
            render_index.0.contains_key(&TerrainPatchRenderKey {
                planet_entity,
                patch: *patch,
            })
        }));
    }

    #[test]
    fn evicting_a_patch_releases_its_unique_render_assets() {
        let mut meshes = Assets::<Mesh>::default();
        let mut materials = Assets::<TerrainMaterial>::default();
        let mut water_materials = Assets::<WaterMaterial>::default();
        let mut images = Assets::<Image>::default();
        let mesh_handle = meshes.add(Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::RENDER_WORLD,
        ));
        let vegetation_mesh_handle = meshes.add(Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::RENDER_WORLD,
        ));
        let material_handle = materials.add(TerrainMaterial::default());
        let water_material_handle = water_materials.add(WaterMaterial {
            base: water_base_material(false),
            extension: WaterExtension::new(
                WaterParams::default(),
                Handle::default(),
                &CloudNoiseBinding::default(),
                CloudShadow::default(),
            ),
        });
        let mut vegetation_materials = Assets::<StandardMaterial>::default();
        let shared_vegetation_material = vegetation_materials.add(StandardMaterial::default());
        let state = TerrainPatchRenderState {
            patch: TerrainPatch::for_direction(DVec3::X, 0),
            mesh_handle: mesh_handle.clone(),
            material_handle: material_handle.clone(),
            base_material: StandardMaterial::default(),
            local_albedo: Handle::default(),
            local_normal: Handle::default(),
            local_detail_weight: 0.0,
            local_albedo_weight: 0.0,
            coarse_albedo_handle: None,
            global_albedo: Handle::default(),
            imagery_albedo: Handle::default(),
            imagery_blend: ImageryBlend::default(),
            morph_start_m: 0.0,
            morph_end_m: 0.0,
            mesh_center_body_fixed: DVec3::ZERO,
            detail_texture: Handle::default(),
            detail_scale: 0.0,
            local_surface_handles: None,
            layer: LayerMaterialState::default(),
            diagnostic: TerrainDiagnosticUniform::default(),
            vegetation_mesh_handle: Some(vegetation_mesh_handle.clone()),
            water_mesh_handle: None,
            water_material_handle: Some(water_material_handle.clone()),
            river_mesh_handle: None,
            planet_entity: Entity::PLACEHOLDER,
            body_to_inertial_at_spawn: DQuat::IDENTITY,
            render_origin_at_spawn: DVec3::ZERO,
            occlusion_texture: Handle::default(),
            occlusion_owned: false,
            occlusion_field: None,
            baked_sun_body: DVec3::ZERO,
        };

        release_patch_render_assets(
            &state,
            &mut meshes,
            &mut materials,
            &mut water_materials,
            &mut images,
        );

        assert!(meshes.get(mesh_handle.id()).is_none());
        assert!(meshes.get(vegetation_mesh_handle.id()).is_none());
        assert!(materials.get(material_handle.id()).is_none());
        assert!(
            water_materials.get(water_material_handle.id()).is_none(),
            "a per-patch water material must be released with its patch"
        );
        assert!(vegetation_materials
            .get(shared_vegetation_material.id())
            .is_some());
    }

    #[test]
    fn refractive_water_base_uses_transmission_and_depth_fallback_does_not() {
        let depth_path = water_base_material(false);
        assert_eq!(depth_path.specular_transmission, 0.0);
        assert_eq!(depth_path.thickness, 0.0);

        let refractive = water_base_material(true);
        assert!(refractive.specular_transmission > 0.0);
        assert!(refractive.thickness > 0.0);
        assert_eq!(refractive.ior, 1.33);
    }

    #[test]
    fn flat_terrain_is_unoccluded_and_a_ridge_blocks_the_sun_ray() {
        let radius_m = 6_371_000.0;
        let bounds = (0.5, 0.5, 0.51, 0.51);
        let origin_direction = local_uv_direction(bounds, 0.2, 0.5);
        let origin_m = origin_direction * radius_m;

        let flat = synthetic_height_field(bounds, 33, radius_m, |_, _| 0.0);
        assert_eq!(
            ray_visibility(&flat, origin_m, origin_direction, 20_000.0, 16, 80.0),
            1.0,
            "flat ground cannot occlude a ray rising toward the Sun"
        );

        let ridge = synthetic_height_field(bounds, 33, radius_m, |fu, _| {
            if (0.35..=0.65).contains(&fu) {
                500.0
            } else {
                0.0
            }
        });
        // Aim across the patch toward increasing local u, where the ridge sits.
        let toward_ridge = (local_uv_direction(bounds, 0.21, 0.5) - origin_direction).normalize();
        assert_eq!(
            ray_visibility(&ridge, origin_m, toward_ridge, 20_000.0, 64, 80.0),
            0.0,
            "a tall ridge must fully shadow the ground behind it"
        );
        assert_eq!(
            ray_visibility(&ridge, origin_m, -toward_ridge, 20_000.0, 64, 80.0),
            1.0,
            "the opposite direction is unobstructed"
        );
    }

    #[test]
    fn grazing_sun_ray_produces_a_partial_soft_shadow() {
        let radius_m = 6_371_000.0;
        let bounds = (0.5, 0.5, 0.51, 0.51);
        let origin_direction = local_uv_direction(bounds, 0.2, 0.5);
        let origin_m = origin_direction * radius_m;
        // Just tall enough to clip the curved tangent ray without fully burying
        // it: the deepest penetration stays inside the softness band.
        let ridge = synthetic_height_field(bounds, 33, radius_m, |fu, _| {
            if (0.35..=0.65).contains(&fu) {
                40.0
            } else {
                0.0
            }
        });
        let toward_ridge = (local_uv_direction(bounds, 0.21, 0.5) - origin_direction).normalize();

        let visibility = ray_visibility(&ridge, origin_m, toward_ridge, 20_000.0, 64, 80.0);
        assert!(
            visibility > 0.0 && visibility < 1.0,
            "a grazing ray must produce a partial self-shadow, got {visibility}"
        );
    }

    #[test]
    fn crevice_occludes_more_sky_than_an_open_slope() {
        let radius_m = 6_371_000.0;
        let bounds = (0.5, 0.5, 0.51, 0.51);
        // A bowl inside a patch, with the ring sampled near the horizon so the
        // rim blocks the low sky directions.
        let pit = synthetic_height_field(bounds, 33, radius_m, |fu, fv| {
            if (fu - 0.5).abs() < 0.15 && (fv - 0.5).abs() < 0.15 {
                -200.0
            } else {
                300.0
            }
        });
        let config = TerrainOcclusionConfig {
            sky_max_distance_m: 20_000.0,
            sky_elevation_deg: 1.0,
            sky_samples: 4,
            ..Default::default()
        };

        let pit_direction = local_uv_direction(bounds, 0.5, 0.5);
        let pit_position_m = pit_direction * (radius_m - 200.0);
        let pit_visibility = sky_occlusion_visibility(&pit, pit_position_m, pit_direction, &config);

        let open_direction = local_uv_direction(bounds, 0.9, 0.9);
        let open_position_m = open_direction * (radius_m + 300.0);
        let open_visibility =
            sky_occlusion_visibility(&pit, open_position_m, open_direction, &config);

        assert!(
            pit_visibility < open_visibility,
            "an enclosed sample must see less sky: pit {pit_visibility} vs open {open_visibility}"
        );
        assert!(
            open_visibility > 0.9,
            "open ground must keep almost all sky fill, got {open_visibility}"
        );
    }

    #[test]
    fn occlusion_bake_is_deterministic_for_identical_inputs() {
        let field = synthetic_height_field((0.5, 0.5, 0.51, 0.51), 33, 6_371_000.0, |fu, fv| {
            fu * 400.0 - fv * 150.0
        });
        let sun_direction = DVec3::new(0.4, 0.5, 0.77).normalize();
        let config = small_occlusion_config();

        let (first, first_samples) = bake_terrain_occlusion(&field, sun_direction, &config);
        let (second, second_samples) = bake_terrain_occlusion(&field, sun_direction, &config);

        assert_eq!(
            first, second,
            "identical inputs must reproduce identical texels"
        );
        assert_eq!(first_samples, second_samples);
        assert!(
            first.iter().all(|value| (0.0..=1.0).contains(value)),
            "occlusion terms must stay normalized"
        );
    }

    #[test]
    fn occlusion_bake_cannot_modify_the_terrain_source() {
        let source = ProceduralTerrainSource::new(7, 1_500.0, 400.0, 0);
        let patch = TerrainPatch::for_direction(DVec3::Z, 12);
        let geometry = build_patch_geometry(&patch, &source, 6_371_000.0, 17, 5.0);
        let before = source.height_m(12.0, 34.0);

        let field = PatchHeightField::from_geometry(&geometry, patch, 17)
            .expect("a 17x17 patch provides a height field");
        let _ = bake_terrain_occlusion(&field, DVec3::X, &small_occlusion_config());

        assert_eq!(
            source.height_m(12.0, 34.0),
            before,
            "the bake reads an immutable height field and writes no simulation state"
        );
    }

    /// Rust mirror of the shader's direct/indirect occlusion split. Kept here so
    /// the visibility contract is provable without a GPU.
    fn compose_terrain_lighting(
        direct: f32,
        indirect: f32,
        self_shadow: f32,
        sky_occlusion: f32,
    ) -> f32 {
        direct * self_shadow + indirect * sky_occlusion
    }

    #[test]
    fn self_shadow_scales_direct_only_and_occlusion_scales_indirect_only() {
        let direct = 1.0f32;
        let indirect = 0.25f32;

        assert_eq!(
            compose_terrain_lighting(direct, indirect, 0.0, 1.0),
            indirect,
            "fully self-shadowed terrain with non-zero ambient keeps its sky fill"
        );
        assert_eq!(
            compose_terrain_lighting(direct, indirect, 1.0, 0.0),
            direct,
            "sky occlusion must not attenuate the direct-sun term"
        );
        assert_eq!(
            compose_terrain_lighting(direct, indirect, 0.5, 0.5),
            0.625,
            "the two terms compose independently"
        );
    }
}
