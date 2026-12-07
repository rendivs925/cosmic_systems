//! Procedural surface detailing for cube-sphere terrain patches (AGENTS.md 27).
//!
//! The streaming/geometry layer produces the planet-centered patch mesh from the
//! shared `TerrainSource`. This module turns that into a *premium* surface:
//!
//! 1. A per-patch **albedo** texture and **tangent-space normal map**, generated
//!    deterministically from the same source so biome color, slope-based rock,
//!    sandy shoreline and snow line all appear with crisp close-up detail
//!    instead of a flat per-vertex color.
//! 2. A merged **vegetation + scatter** mesh (low-poly trees and rocks) placed
//!    only on vegetated, low-slope, above-water ground, spawned as a single
//!    draw call per patch (one merged mesh, not per-plant entities).
//!
//! Everything is seeded from the patch coordinates, so it is reproducible and
//! independent of frame rate or spawn order (AGENTS.md 26, 44).
//!
//! Per-patch surface maps live in [`surface_maps`]; scatter and river meshes
//! live in [`scatter`].

mod grounding;
pub(crate) use grounding::surface_radius;
mod layers;
mod scatter;
mod surface_maps;

pub use scatter::{build_river_mesh, build_vegetation_mesh, build_vegetation_mesh_with_land_cover};
pub use surface_maps::build_patch_surfaces;
use surface_maps::{COARSE_ALBEDO_TEX_RES, SURFACE_TEX_RES};

/// Texels per side of the per-patch local surface maps. Exposed to the shader
/// parity test so the mean-mip level stays the single-texel level.
#[cfg(test)]
pub(crate) const fn surface_tex_res() -> u32 {
    SURFACE_TEX_RES
}

pub(crate) use layers::{
    build_layer_weight_map, layer_texture_set, LAYER_HEIGHT_CONTRAST, LAYER_NORMAL_STRENGTH,
    LAYER_TILING_SCALE, NEAR_DETAIL_SCALE, NEAR_DETAIL_STRENGTH,
};
use surface_maps::build_patch_coarse_albedo;

use super::mips::{mip_chain_rgba8, MipFilter};
use crate::domain::services::cube_sphere::{
    direction_to_lat_lon, face_uv_to_direction, PatchGeometry, TerrainPatch,
};
use crate::domain::services::land_cover::LandCoverLookup;
use crate::domain::services::soil::SoilLookup;
use crate::domain::services::surface_fields::SurfaceFieldsLookup;
use crate::domain::services::terrain_source::{
    slope_deg_at, surface_appearance, surface_roughness, with_river_appearance, TerrainSource,
};
use crate::domain::services::vegetation::VegetationConfig;
use bevy::asset::RenderAssetUsages;
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::math::DVec3;
use bevy::prelude::Image;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy_mesh::Mesh;

/// Per-patch geometry caps. Full density is reached at local L14; coarser
/// presentation uses fewer plants per square meter within the same mesh cap.
const TREE_COUNT: usize = VegetationConfig::DEFAULT.tree_budget;
/// A bounded carpet of crossed billboards makes close vegetation read as grass
/// without adding entities or unique materials.
const GRASS_CLUMP_COUNT: usize = VegetationConfig::DEFAULT.grass_budget;
const ROCK_COUNT: usize = 28;
const SCATTER_FULL_DENSITY_LEVEL: u32 = VegetationConfig::DEFAULT.full_density_level;
/// Scatter candidates below this land-cover density are dropped entirely; above
/// it they are thinned probabilistically so density falls off smoothly.
const TREE_MIN_DENSITY: f64 = VegetationConfig::DEFAULT.tree_min_density;
const GRASS_MIN_DENSITY: f64 = VegetationConfig::DEFAULT.grass_min_density;
/// Maximum procedurally generated rock bodies in one scree cluster.
const ROCK_MAX_LUMPS: usize = 3;
/// Solid trunk prisms share the single rock tessellation budget.
const TRUNK_SEGMENTS: usize = 6;
/// Radial segments around an extruded branch. Branches are thin and short, so
/// they need fewer segments than the trunk while remaining round in the near field.
const BRANCH_SEGMENTS: usize = 4;
/// Maximum primary branches across all species (palm uses six). Used only to
/// reserve the merged-mesh byte budget.
const BRANCH_MAX_COUNT: usize = 6;
/// Points (rings) along one extruded branch curve, including both endpoints.
const BRANCH_RINGS: usize = 3;
/// Crossed planes per branch-tip canopy lobe. The tips stay cheap cards: they are
/// small, they sit on a branch, and the flat look came from the stacked crown
/// layers, which are now volumes.
const BRANCH_CANOPY_CARD_PLANES: usize = 2;
/// Latitude rings in a near-band canopy volume. Three rings plus two poles give a
/// shell that reads round without a per-tree tessellation cost worth reserving.
pub(crate) const CANOPY_VOLUME_RINGS: usize = 3;
/// Longitudes around a near-band canopy volume.
pub(crate) const CANOPY_VOLUME_SEGMENTS: usize = 6;
/// Procedural rock base-shape tessellation. Rings and segments are bounded so
/// the displaced rock reads as faceted geology without inflating the per-patch
/// merged-mesh reservation beyond the previous boulder footprint by more than a
/// small margin.
const ROCK_SEGMENTS: usize = 8;
const ROCK_RINGS: usize = 5;
/// Maximum stacked canopy layers across all species (conifer uses three).
/// Used only to reserve the merged-mesh byte budget.
const CANOPY_CARD_LAYERS: usize = 3;
/// Crossed planes per grass tuft.
const GRASS_CARD_PLANES: usize = 3;
/// Position (12) + normal (12) + vertex colour (16) + UV (8).
const VEGETATION_BYTES_PER_VERTEX: u64 = 48;
const VEGETATION_BYTES_PER_INDEX: u64 = 4;

/// Resolution (texels per side) of the procedural foliage atlas. The atlas is
/// generated deterministically at startup, so no binary texture asset is
/// committed and the shapes stay reproducible for a fixed build.
pub(crate) const VEGETATION_ATLAS_RES: u32 = 256;
/// Atlas regions are laid out 2x2 (each cell half the atlas on a side), in
/// `[u0, v0, u1, v1]`. `v0` is the top of the region.
const GRASS_UV: [f32; 4] = [0.0, 0.0, 0.5, 0.5];
const CONIFER_UV: [f32; 4] = [0.5, 0.0, 1.0, 0.5];
const BROADLEAF_UV: [f32; 4] = [0.0, 0.5, 0.5, 1.0];
/// Bark fills the bottom-right cell, excluding a reserved opaque patch in its
/// top-left corner that boulders sample. Trunks, branches, and buttresses map
/// their full UV range into this box.
const BARK_UV: [f32; 4] = [0.625, 0.625, 1.0, 1.0];
/// A fully opaque texel for solid geometry (boulders) that must not be discarded
/// by the foliage material's alpha mask. Sits at the centre of the reserved
/// opaque patch at the bark cell's top-left corner.
const OPAQUE_UV: [f32; 2] = [0.5625, 0.5625];

/// Map a normalized `(u, v)` into the bark region: `u` wraps around the trunk
/// and `v = 0` is the base, `v = 1` the tip, so the vertical grain runs up the
/// plant. Trunks, branches, and buttresses share this mapping.
pub(crate) fn bark_uv(u: f64, v: f64) -> [f32; 2] {
    let u = u.rem_euclid(1.0) as f32;
    let v = v.clamp(0.0, 1.0) as f32;
    [
        BARK_UV[0] + u * (BARK_UV[2] - BARK_UV[0]),
        BARK_UV[3] + v * (BARK_UV[1] - BARK_UV[3]),
    ]
}

/// Minimum drainage strength at which a river ribbon texel is emitted.
const RIVER_MIN_STRENGTH: f64 = 0.28;
/// Lift of the river surface above the sampled terrain, in meters. Small enough
/// to hug the channel, large enough to avoid z-fighting with the ground.
const RIVER_SURFACE_OFFSET_M: f64 = 0.35;
/// Position (12) + normal (12) + UV (8) + vertex colour (16).
const RIVER_BYTES_PER_VERTEX: u64 = 48;
const RIVER_BYTES_PER_INDEX: u64 = 4;

/// Conservative upper bound for a patch's river ribbon at the given core grid
/// resolution. Used by the streaming memory budget so a fine patch that crosses
/// a drainage network reserves its water geometry up front.
pub(crate) fn max_river_mesh_bytes(resolution: u32) -> u64 {
    let res = u64::from(resolution.max(2));
    let vertices = res * res;
    let indices = 6 * (res - 1) * (res - 1);
    vertices * RIVER_BYTES_PER_VERTEX + indices * RIVER_BYTES_PER_INDEX
}
/// Vegetation is deferred until close-range geometry is available; coarser
/// patches retain the global geographic albedo and scalar surface properties.
/// Trees persist one LOD ring coarser than ground cover and rocks so zooming out
/// does not abruptly remove all recognisable vegetation.
pub(crate) const VEGETATION_MIN_PATCH_LEVEL: u32 = 11;

/// Far-field trees are drawn as cheap crossed-card impostors below the full-tree
/// gate, down to this level, so zooming out keeps recognisable distant forest
/// instead of dropping all vegetation at the coarse-tree boundary. Impostor
/// sites use the same nested lattice, so a patch refining past this gate turns
/// its impostors into the full trees that occupy the same positions.
pub(crate) const VEGETATION_IMPOSTOR_MIN_PATCH_LEVEL: u32 = 8;

/// Ground cover (grass) and small rocks are only placed on close patches. They
/// are too small to resolve further out, so they use a tighter level gate than
/// trees and never inflate a coarse patch's mesh budget.
pub(crate) const VEGETATION_GROUND_COVER_MIN_PATCH_LEVEL: u32 = 12;

/// Local albedo/normal maps begin one level coarser than vegetation. A patch's
/// detail then fades in over three LOD rings instead of appearing on a single
/// hard boundary, which otherwise reads as one detailed block beside flat ones.
pub(crate) const LOCAL_SURFACE_MIN_PATCH_LEVEL: u32 = 11;

/// Coarse source-derived albedo tier. The close-range map only arrives at
/// LOD 11, leaving 5–50 km ground with the global 5 km/texel overview alone.
/// This tier supplies a bounded colour-only map for that band so terrain does
/// not read as one flat green sheet at ascent altitude.
pub(crate) const COARSE_ALBEDO_MIN_PATCH_LEVEL: u32 = 5;
/// Last LOD owned by the coarse tier. From LOD 11 the full albedo/normal map is
/// used instead, so the two tiers never bind at the same patch.
pub(crate) const COARSE_ALBEDO_MAX_PATCH_LEVEL: u32 = 10;
/// Weight of the coarse albedo tint over the global overview.
pub(crate) const COARSE_ALBEDO_WEIGHT: f32 = 0.5;
/// Stored bytes for one 32² RGBA8 coarse albedo map including its mip chain.
pub(crate) const COARSE_ALBEDO_MAP_BYTES: u64 =
    COARSE_ALBEDO_TEX_RES as u64 * COARSE_ALBEDO_TEX_RES as u64 * 4 * 4 / 3;

/// Whether a patch uses the coarse, colour-only material tier.
pub(crate) fn supports_coarse_albedo(patch_level: u32) -> bool {
    (COARSE_ALBEDO_MIN_PATCH_LEVEL..=COARSE_ALBEDO_MAX_PATCH_LEVEL).contains(&patch_level)
}

/// Whether the layered ground material is selected for this build. Native
/// `dem` builds use the layered splat path; browser / no-`dem` builds keep the
/// single-layer surface appearance fallback. Evaluated at runtime so both paths
/// stay compiled and the fallback is explicit.
pub(crate) const LAYERED_MATERIAL_SUPPORTED: bool = cfg!(feature = "dem");

/// Continuous detail contribution for a patch level. Zero below the map range,
/// ramping to full detail by level 13 so adjacent LODs blend rather than pop.
pub(crate) fn local_detail_weight(patch_level: u32) -> f32 {
    match patch_level {
        0..=10 => 0.0,
        11 => 0.4,
        12 => 0.7,
        _ => 1.0,
    }
}

/// Albedo and normal maps are both RGBA8 textures. The stored size includes the
/// full mip chain, which adds one third over the base level.
pub(crate) const LOCAL_SURFACE_MAP_BYTES: u64 =
    SURFACE_TEX_RES as u64 * SURFACE_TEX_RES as u64 * 8 * 4 / 3;

/// Conservative mesh bytes for `tree_count` merged canopy trees. Shared by the
/// full-density and coarse-only budgets so the two can never drift apart.
const fn tree_vegetation_mesh_bytes(tree_count: usize) -> u64 {
    // Every non-impostor patch draws one volumetric shell per canopy layer plus
    // a cheap crossed card per branch tip.
    let volume_vertices = CANOPY_VOLUME_RINGS * CANOPY_VOLUME_SEGMENTS + 2;
    let volume_indices = 6 * CANOPY_VOLUME_SEGMENTS;
    let tree_vertices = 2 * (TRUNK_SEGMENTS + 1)
        + BRANCH_MAX_COUNT * BRANCH_RINGS * (BRANCH_SEGMENTS + 1)
        + CANOPY_CARD_LAYERS * volume_vertices
        + BRANCH_MAX_COUNT * BRANCH_CANOPY_CARD_PLANES * 4;
    let tree_indices = TRUNK_SEGMENTS * 6
        + BRANCH_MAX_COUNT * (BRANCH_RINGS - 1) * BRANCH_SEGMENTS * 6
        + CANOPY_CARD_LAYERS * volume_indices
        + BRANCH_MAX_COUNT * BRANCH_CANOPY_CARD_PLANES * 6;
    tree_count as u64
        * (tree_vertices as u64 * VEGETATION_BYTES_PER_VERTEX
            + tree_indices as u64 * VEGETATION_BYTES_PER_INDEX)
}

/// Conservative maximum allocation for one full-density merged vegetation mesh.
/// Streaming reserves it for close patches before worker generation knows their
/// biome.
pub(crate) const MAX_VEGETATION_MESH_BYTES: u64 = {
    let boulder_vertices = (ROCK_RINGS + 1) * ROCK_SEGMENTS;
    let boulder_indices = ROCK_RINGS * ROCK_SEGMENTS * 6;
    let rock_vertices = ROCK_COUNT * ROCK_MAX_LUMPS * boulder_vertices;
    let rock_indices = ROCK_COUNT * ROCK_MAX_LUMPS * boulder_indices;
    let grass_vertices = GRASS_CARD_PLANES * 4;
    let grass_indices = GRASS_CARD_PLANES * 6;
    let vertices = rock_vertices + GRASS_CLUMP_COUNT * grass_vertices;
    let indices = rock_indices + GRASS_CLUMP_COUNT * grass_indices;
    tree_vegetation_mesh_bytes(scatter::FULL_TREE_BUDGET_CAP)
        + vertices as u64 * VEGETATION_BYTES_PER_VERTEX
        + indices as u64 * VEGETATION_BYTES_PER_INDEX
};

/// Conservative maximum allocation for one coarse, tree-only vegetation mesh.
/// Coarse patches build no rocks or ground cover, so only the capped trees are
/// reserved. Keeps coarse vegetation inside the accounted streaming budget.
pub(crate) const MAX_COARSE_VEGETATION_MESH_BYTES: u64 =
    tree_vegetation_mesh_bytes(scatter::COARSE_TREE_BUDGET_CAP);

/// Conservative maximum allocation for one far-field impostor vegetation mesh.
/// Impostor patches build only crossed cards, so the reservation is a small
/// fraction of a coarse tree-only mesh.
pub(crate) const MAX_IMPOSTOR_VEGETATION_MESH_BYTES: u64 = {
    let vertices =
        scatter::IMPOSTOR_TREE_BUDGET_CAP as u64 * scatter::IMPOSTOR_CARD_PLANES as u64 * 4;
    let indices =
        scatter::IMPOSTOR_TREE_BUDGET_CAP as u64 * scatter::IMPOSTOR_CARD_PLANES as u64 * 6;
    vertices * VEGETATION_BYTES_PER_VERTEX + indices * VEGETATION_BYTES_PER_INDEX
};

// The full lattice must stay within the configured tree budget, so the config
// remains the single source of truth for per-patch placement capacity.
const _: () = assert!(
    scatter::FULL_TREE_BUDGET_CAP <= TREE_COUNT,
    "the full tree lattice must stay within the configured tree budget"
);

pub(crate) fn supports_vegetation(patch_level: u32) -> bool {
    patch_level >= VEGETATION_IMPOSTOR_MIN_PATCH_LEVEL
}

/// Whether a vegetated patch is drawn as far-field impostors only (below the
/// full-tree gate) rather than full trunk/branch/canopy geometry.
pub(crate) fn vegetation_is_impostor_only(patch_level: u32) -> bool {
    patch_level < VEGETATION_MIN_PATCH_LEVEL
}

pub(crate) fn supports_local_surfaces(patch_level: u32) -> bool {
    patch_level >= LOCAL_SURFACE_MIN_PATCH_LEVEL
}

/// Resolution of the shared tiling micro-detail texture.
const TERRAIN_DETAIL_RES: u32 = 256;
/// Cells across the tile at the base octave. Integral octave frequencies keep
/// every octave seamless when wrapped, so the texture tiles without a seam.
const TERRAIN_DETAIL_PERIOD: i64 = 8;
/// Tangent-space XY gain applied to the detail height gradient.
const TERRAIN_DETAIL_NORMAL_GAIN: f64 = 2.4;

fn detail_hash(ix: i64, iy: i64) -> f64 {
    let h = (ix as u64)
        .wrapping_mul(374_761_393)
        .wrapping_add((iy as u64).wrapping_mul(668_265_263));
    let h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    ((h ^ (h >> 16)) & 0x00FF_FFFF) as f64 / 0x00FF_FFFF as f64
}

fn detail_noise(x: f64, y: f64, period: i64) -> f64 {
    let ix = x.floor() as i64;
    let iy = y.floor() as i64;
    let fx = x - ix as f64;
    let fy = y - iy as f64;
    let ux = fx * fx * (3.0 - 2.0 * fx);
    let uy = fy * fy * (3.0 - 2.0 * fy);
    let wrap = |value: i64| value.rem_euclid(period);
    let a = detail_hash(wrap(ix), wrap(iy));
    let b = detail_hash(wrap(ix + 1), wrap(iy));
    let c = detail_hash(wrap(ix), wrap(iy + 1));
    let d = detail_hash(wrap(ix + 1), wrap(iy + 1));
    let ab = a + (b - a) * ux;
    let cd = c + (d - c) * ux;
    (ab + (cd - ab) * uy) * 2.0 - 1.0
}

fn detail_fbm(u: f64, v: f64) -> f64 {
    let mut sum = 0.0;
    let mut weight_sum = 0.0;
    let mut amplitude = 0.6;
    let mut period = TERRAIN_DETAIL_PERIOD;
    for _ in 0..3 {
        sum += amplitude * detail_noise(u * period as f64, v * period as f64, period);
        weight_sum += amplitude;
        amplitude *= 0.5;
        period *= 2;
    }
    sum / weight_sum
}

/// Build the shared micro-detail texture sampled triplanar by the terrain
/// shader: RG is a tangent-space normal, B is subtle albedo variation, A is
/// roughness variation. It carries the surface grain that satellite imagery at
/// ten metres per texel cannot resolve. Deterministic and seam-tiled.
pub(crate) fn terrain_detail_texture() -> Image {
    let res = TERRAIN_DETAIL_RES as usize;
    let mut height = vec![0.0f64; res * res];
    for j in 0..res {
        for i in 0..res {
            height[j * res + i] = detail_fbm(i as f64 / res as f64, j as f64 / res as f64);
        }
    }
    let sample = |i: i64, j: i64| {
        let i = i.rem_euclid(res as i64) as usize;
        let j = j.rem_euclid(res as i64) as usize;
        height[j * res + i]
    };
    let mut data = vec![0u8; res * res * 4];
    for j in 0..res {
        for i in 0..res {
            let dx = (sample(i as i64 + 1, j as i64) - sample(i as i64 - 1, j as i64)) * 0.5;
            let dy = (sample(i as i64, j as i64 + 1) - sample(i as i64, j as i64 - 1)) * 0.5;
            let nx = -dx * TERRAIN_DETAIL_NORMAL_GAIN;
            let ny = -dy * TERRAIN_DETAIL_NORMAL_GAIN;
            let length = (nx * nx + ny * ny + 1.0).sqrt();
            let h = height[j * res + i];
            let index = (j * res + i) * 4;
            data[index] = (((nx / length) * 0.5 + 0.5) * 255.0)
                .round()
                .clamp(0.0, 255.0) as u8;
            data[index + 1] = (((ny / length) * 0.5 + 0.5) * 255.0)
                .round()
                .clamp(0.0, 255.0) as u8;
            data[index + 2] = ((0.5 + h * 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
            data[index + 3] = ((0.5 + h * 0.35) * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    let (data, levels) = mip_chain_rgba8(res as u32, res as u32, &data, MipFilter::Color);
    let mut image = Image::new_uninit(
        Extent3d {
            width: res as u32,
            height: res as u32,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.data = Some(data);
    image.texture_descriptor.mip_level_count = levels;
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        anisotropy_clamp: 8,
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        ..ImageSamplerDescriptor::default()
    });
    image
}

/// Build the deterministic foliage atlas used by the vegetation material. The
/// per-vertex colour still controls hue; the atlas carries the alpha cut-out
/// shapes plus procedural surface detail: leaf mottling on the foliage cells and
/// vertical grain on the bark cell. A reserved opaque patch at the bark cell's
/// top-left corner lets boulders sample solid geometry that the alpha mask never
/// discards.
///
/// The atlas ships a complete mip chain and bleeds the foliage colour into every
/// transparent texel. Both are required for a minified alpha mask: without mips
/// a 256² cut-out sampled under a tree several kilometres away hits individual
/// leaf and gap texels every frame, so the silhouette breaks into dark specks
/// that move with the wind. Without the colour bleed the transparent texels are
/// black, and ordinary box filtering darkens every mip edge even when the mask
/// survives.
pub(crate) fn vegetation_atlas() -> Image {
    let res = VEGETATION_ATLAS_RES as usize;
    let cell = res / 2;
    // Start from the foliage's neutral colour with zero coverage. Shapes below
    // overwrite both channels; every texel they leave untouched keeps a valid
    // colour and only loses coverage.
    let mut data = vec![255u8; res * res * 4];
    for texel in data.as_chunks_mut::<4>().0 {
        texel[3] = 0;
    }

    draw_grass_tuft(&mut data, res, 0, 0, cell);
    draw_conifer(&mut data, res, cell, 0, cell);
    draw_broadleaf_canopy(&mut data, res, 0, cell, cell);
    draw_bark(&mut data, res, cell, cell, cell);

    // Reserve a fully opaque, detail-free patch for boulders at the bark cell's
    // top-left corner, so rocks never inherit bark grain or the alpha mask.
    fill_region(&mut data, res, cell, cell, BARK_OPAQUE_PATCH, 255);

    // Leaf mottling on the three foliage cells, applied only where the alpha
    // shape is present so the cut-out silhouettes are preserved.
    mottle_foliage(&mut data, res, 0, 0, cell, 0x6A11);
    mottle_foliage(&mut data, res, cell, 0, cell, 0x0C0F);
    mottle_foliage(&mut data, res, 0, cell, cell, 0x1B0A);

    // A transparent texel must never contribute black to a filtered edge. The
    // drawing helpers leave the initial white in place; assert it here by
    // rewriting any zeroed RGB that a future helper might introduce.
    for texel in data.as_chunks_mut::<4>().0 {
        if texel[3] == 0 {
            texel[0] = 255;
            texel[1] = 255;
            texel[2] = 255;
        }
    }

    let (mip_data, mip_levels) = mip_chain_rgba8(res as u32, res as u32, &data, MipFilter::Color);
    let mut image = Image::new_uninit(
        Extent3d {
            width: res as u32,
            height: res as u32,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.data = Some(mip_data);
    image.texture_descriptor.mip_level_count = mip_levels;
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        anisotropy_clamp: 8,
        ..Default::default()
    });
    image
}

/// Side of the reserved opaque rock patch at the bark cell's top-left corner, in
/// texels. Its centre is [`OPAQUE_UV`].
const BARK_OPAQUE_PATCH: usize = 32;

fn fill_region(data: &mut [u8], res: usize, ox: usize, oy: usize, size: usize, alpha: u8) {
    for y in oy..(oy + size).min(res) {
        for x in ox..(ox + size).min(res) {
            set_alpha(data, res, x, y, alpha);
        }
    }
}

/// Overwrite alpha only where it is currently lower, so overlapping shapes
/// union instead of erasing each other.
fn raise_alpha(data: &mut [u8], res: usize, x: usize, y: usize, alpha: u8) {
    if x >= res || y >= res {
        return;
    }
    let index = (y * res + x) * 4;
    if alpha > data[index + 3] {
        set_alpha(data, res, x, y, alpha);
    }
}

fn set_alpha(data: &mut [u8], res: usize, x: usize, y: usize, alpha: u8) {
    set_texel(data, res, x, y, alpha, [255, 255, 255]);
}

/// Write one texel's colour and alpha.
fn set_texel(data: &mut [u8], res: usize, x: usize, y: usize, alpha: u8, rgb: [u8; 3]) {
    if x >= res || y >= res {
        return;
    }
    let index = (y * res + x) * 4;
    data[index] = rgb[0];
    data[index + 1] = rgb[1];
    data[index + 2] = rgb[2];
    data[index + 3] = alpha;
}

/// Deterministic per-texel hash in `[0, 1]`.
fn atlas_hash(x: usize, y: usize, seed: u32) -> f32 {
    let mut h = (x as u32)
        .wrapping_mul(0x27d4_eb2d)
        .wrapping_add((y as u32).wrapping_mul(0x1656_67b1))
        .wrapping_add(seed);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2c1b_3c6d);
    h ^= h >> 12;
    (h & 0xffff) as f32 / 65535.0
}

/// Bilinear value noise over the atlas grid, sampled at `(x, y)` scaled by
/// `freq` cells across the region. Smooth and deterministic.
fn atlas_value_noise(x: usize, y: usize, freq: usize, seed: u32) -> f32 {
    let freq = freq.max(1);
    let fx = x as f32 * freq as f32 / VEGETATION_ATLAS_RES as f32;
    let fy = y as f32 * freq as f32 / VEGETATION_ATLAS_RES as f32;
    let x0 = fx.floor() as usize;
    let y0 = fy.floor() as usize;
    let tx = fx - x0 as f32;
    let ty = fy - y0 as f32;
    let sx = tx * tx * (3.0 - 2.0 * tx);
    let sy = ty * ty * (3.0 - 2.0 * ty);
    let a = atlas_hash(x0, y0, seed);
    let b = atlas_hash(x0 + 1, y0, seed);
    let c = atlas_hash(x0, y0 + 1, seed);
    let d = atlas_hash(x0 + 1, y0 + 1, seed);
    let top = a + (b - a) * sx;
    let bottom = c + (d - c) * sx;
    top + (bottom - top) * sy
}

/// Paint vertical bark grain into one cell. The grain varies strongly across the
/// circumference (constant down the trunk) so ridges read as vertical streaks,
/// with a little per-texel roughness. Colour is kept near-neutral so the
/// per-vertex trunk colour still supplies the hue.
fn draw_bark(data: &mut [u8], res: usize, ox: usize, oy: usize, size: usize) {
    for y in 0..size {
        for x in 0..size {
            let gx = ox + x;
            let gy = oy + y;
            let across = atlas_value_noise(gx, 0, 16, 0x00BA);
            let ridge = atlas_value_noise(gx, 0, 5, 0x0BA2);
            let rough = atlas_hash(gx, gy, 0x5EED);
            let shade = (0.60 + 0.26 * across + 0.14 * ridge + 0.06 * rough).clamp(0.45, 1.0);
            let value = (shade * 255.0) as u8;
            set_texel(data, res, gx, gy, 255, [value, value, value]);
        }
    }
}

/// Add procedural leaf mottling to one foliage cell, preserving the alpha shape.
/// A coarse two-octave brightness field breaks up the flat card colour; a slight
/// warm/cool shift keeps the foliage from reading as a uniform tint.
fn mottle_foliage(data: &mut [u8], res: usize, ox: usize, oy: usize, size: usize, seed: u32) {
    for y in 0..size {
        for x in 0..size {
            let gx = ox + x;
            let gy = oy + y;
            let index = (gy * res + gx) * 4;
            if data[index + 3] == 0 {
                continue;
            }
            let coarse = atlas_value_noise(gx, gy, 5, seed);
            let fine = atlas_value_noise(gx, gy, 13, seed ^ 0x9E37);
            let brightness = (0.68 + 0.24 * coarse + 0.12 * fine).clamp(0.45, 1.0);
            // Warm the brighter clumps (yellow-green) and cool the darker ones.
            let warm = (coarse - 0.5) * 0.14;
            let r = (brightness * (1.0 + warm) * 255.0).clamp(0.0, 255.0) as u8;
            let g = (brightness * 255.0).clamp(0.0, 255.0) as u8;
            let b = (brightness * (1.0 - warm) * 255.0).clamp(0.0, 255.0) as u8;
            data[index] = r;
            data[index + 1] = g;
            data[index + 2] = b;
        }
    }
}

/// A tuft of tapered blades rising from the bottom edge of the region.
fn draw_grass_tuft(data: &mut [u8], res: usize, ox: usize, oy: usize, size: usize) {
    const BLADES: usize = 9;
    let s = size as f64;
    for blade in 0..BLADES {
        let base_x = s * (0.09 + 0.82 * blade as f64 / (BLADES - 1) as f64);
        let lean = ((blade % 3) as f64 - 1.0) * s * 0.10;
        let height = s * (0.55 + 0.35 * (blade % 4) as f64 / 3.0);
        let steps = (height.ceil() as usize).max(1);
        for step in 0..=steps {
            let t = step as f64 / steps as f64;
            let y_local = s - 1.0 - height * t;
            let center = base_x + lean * t * t;
            let half_width = s * 0.035 * (1.0 - t) + 0.35;
            let x0 = (center - half_width).floor().max(0.0) as usize;
            let x1 = (center + half_width).ceil().min(s - 1.0) as usize;
            let y = oy + y_local.round().clamp(0.0, s - 1.0) as usize;
            for x in x0..=x1 {
                raise_alpha(data, res, ox + x, y, 255);
            }
        }
    }
}

/// A triangular conifer silhouette over a short trunk.
fn draw_conifer(data: &mut [u8], res: usize, ox: usize, oy: usize, size: usize) {
    let s = size as f64;
    let apex_y = s * 0.02;
    let base_y = s * 0.84;
    let center_x = s * 0.5;
    for y in apex_y as usize..=base_y as usize {
        let t = (y as f64 - apex_y) / (base_y - apex_y);
        let half = s * 0.44 * t + 0.5;
        let x0 = (center_x - half).max(0.0) as usize;
        let x1 = (center_x + half).min(s - 1.0) as usize;
        for x in x0..=x1 {
            raise_alpha(data, res, ox + x, oy + y, 255);
        }
    }
    for y in (s * 0.82) as usize..size {
        for x in (s * 0.45) as usize..=(s * 0.55) as usize {
            raise_alpha(data, res, ox + x, oy + y, 255);
        }
    }
}

/// A rounded broadleaf crown, unioned from overlapping lobes with a few gaps so
/// the silhouette reads as leaves rather than a solid disc.
fn draw_broadleaf_canopy(data: &mut [u8], res: usize, ox: usize, oy: usize, size: usize) {
    let s = size as f64;
    let lobes = [
        (0.38, 0.34, 0.22),
        (0.62, 0.36, 0.23),
        (0.50, 0.52, 0.25),
        (0.30, 0.54, 0.18),
        (0.70, 0.54, 0.18),
        (0.50, 0.30, 0.20),
    ];
    let holes = [(0.44, 0.40, 0.06), (0.58, 0.48, 0.06), (0.38, 0.53, 0.05)];

    for y in 0..size {
        for x in 0..size {
            let lx = x as f64 / s;
            let ly = y as f64 / s;
            let inside = lobes
                .iter()
                .any(|&(cx, cy, r)| ((lx - cx).powi(2) + (ly - cy).powi(2)).sqrt() <= r);
            if inside {
                raise_alpha(data, res, ox + x, oy + y, 255);
            }
        }
    }
    for y in 0..size {
        for x in 0..size {
            let lx = x as f64 / s;
            let ly = y as f64 / s;
            let in_hole = holes
                .iter()
                .any(|&(cx, cy, r)| ((lx - cx).powi(2) + (ly - cy).powi(2)).sqrt() <= r);
            if in_hole {
                set_alpha(data, res, ox + x, oy + y, 0);
            }
        }
    }
    for y in (s * 0.70) as usize..size {
        for x in (s * 0.46) as usize..=(s * 0.54) as usize {
            raise_alpha(data, res, ox + x, oy + y, 255);
        }
    }
}

/// Source-derived patch data built by the streaming worker and consumed once by
/// the render upload path. Keeping it here prevents asset upload from sampling
/// a DEM, triggering erosion, or generating scatter on the presentation thread.
pub(crate) struct PreparedPatchSurface {
    pub vertex_colors: Vec<[f32; 4]>,
    pub roughness: f32,
    pub metallic: f32,
    pub local_surfaces: Option<(Image, Image)>,
    /// Colour-only source-derived albedo for the mid-distance band. `None` for
    /// close patches (the full map owns them) and planet-scale patches.
    pub coarse_albedo: Option<Image>,
    /// Per-patch layer-weight map ([grass, soil, rock, sand]); snow is derived
    /// in the shader. Presentation-only; never read by collision or physics.
    pub layer_weights: Option<Image>,
    pub vegetation: Option<(Mesh, DVec3)>,
    /// River ribbon mesh plus its body-fixed anchor, or `None` when no channel
    /// crosses the patch.
    pub river: Option<(Mesh, DVec3)>,
}

pub(crate) fn prepare_patch_surface(
    source: &dyn TerrainSource,
    patch: &TerrainPatch,
    geometry: &PatchGeometry,
    radius_m: f64,
    land_cover: Option<&dyn LandCoverLookup>,
    soil: Option<&dyn SoilLookup>,
    fields: Option<&dyn SurfaceFieldsLookup>,
) -> PreparedPatchSurface {
    // Global Earth albedo supplies broad geography. Source-derived local maps
    // are generated only once their detail is visible at close range.
    let uses_erosion_surface_data = supports_local_surfaces(patch.level);

    let center = patch.center_direction();
    let (lat, lon) = direction_to_lat_lon(center);
    let height_m = source.mesh_height_m(lat, lon, patch.level);
    let moisture = if uses_erosion_surface_data {
        source.moisture(lat, lon)
    } else {
        source.overview_moisture(lat, lon)
    };
    let slope_deg = if uses_erosion_surface_data {
        slope_deg_at(source, lat, lon)
    } else {
        source.overview_slope_deg(lat, lon)
    };
    let river_strength = if uses_erosion_surface_data {
        source.river_strength(lat, lon)
    } else {
        0.0
    };
    let elevation_m = height_m - source.sea_level_height_m(lat, lon);
    let appearance = with_river_appearance(
        surface_appearance(elevation_m, moisture, source.zone_lat(lat), slope_deg),
        river_strength,
    );
    // Per-vertex roughness. It used to be one scalar per patch sampled at the
    // patch centre, which turned a continuous coastline into a patch-shaped
    // staircase of 0.25 seafloor beside 0.85 land. Every input of the roughness
    // law is available per vertex without a source query: the height comes from
    // the vertex itself, the latitude zone from its direction, and the slope
    // from its normal. Shared boundary vertices therefore get identical values
    // at every LOD and across cube faces, so the field cannot step at a seam.
    // Green carries roughness to the fragment shader; red stays free for the LOD
    // morph offset, which the mesh builder writes there.
    let datum_radius_m = radius_m + source.sea_level_height_m(lat, lon);
    let vertex_colors: Vec<[f32; 4]> = geometry
        .positions
        .iter()
        .zip(geometry.normals.iter())
        .map(|(position, normal)| {
            let position = DVec3::from_array(*position);
            let vertex_radius = position.length();
            let radial = if vertex_radius > f64::EPSILON {
                position / vertex_radius
            } else {
                DVec3::Y
            };
            let (vertex_latitude_deg, _) = direction_to_lat_lon(radial);
            let normal = DVec3::from_array(*normal);
            let slope_deg = normal.dot(radial).clamp(-1.0, 1.0).acos().to_degrees();
            let roughness = surface_roughness(
                vertex_radius - datum_radius_m,
                source.zone_lat(vertex_latitude_deg),
                slope_deg,
            );
            [1.0, roughness, 0.0, 1.0]
        })
        .collect();
    let local_surfaces = supports_local_surfaces(patch.level)
        .then(|| build_patch_surfaces(source, patch, geometry, radius_m, land_cover, soil, fields));
    let coarse_albedo = supports_coarse_albedo(patch.level)
        .then(|| build_patch_coarse_albedo(source, patch, land_cover, soil, fields));
    // The layered material is selected at runtime from build capability. Browser
    // / no-`dem` builds keep the single-layer surface appearance path unchanged.
    let layer_weights = (LAYERED_MATERIAL_SUPPORTED && supports_local_surfaces(patch.level))
        .then(|| build_layer_weight_map(source, patch));
    let vegetation_anchor = center * (radius_m + height_m);
    let vegetation = supports_vegetation(patch.level)
        .then(|| {
            scatter::build_grounded_vegetation_mesh(
                source,
                patch,
                radius_m,
                &vegetation_anchor,
                land_cover,
                fields,
                Some(geometry),
            )
        })
        .flatten()
        .map(|mesh| (mesh, vegetation_anchor));
    // Rivers only resolve once the drainage network is represented by close
    // geometry, and share the vegetation anchor's local frame.
    let river = supports_local_surfaces(patch.level)
        .then(|| build_river_mesh(source, geometry, &vegetation_anchor))
        .flatten()
        .map(|mesh| (mesh, vegetation_anchor));
    PreparedPatchSurface {
        vertex_colors,
        roughness: appearance.roughness,
        metallic: appearance.metallic,
        local_surfaces,
        coarse_albedo,
        layer_weights,
        vegetation,
        river,
    }
}

#[cfg(test)]
mod tests {
    use super::scatter::{
        plan_rock_bodies, rock_acceptance_probability, rock_candidates, scatter_count_for_level,
        tree_side_for_level, tree_site_gate, MeshAccum, RockBody, COARSE_TREE_BUDGET_CAP,
        FULL_TREE_BUDGET_CAP, IMPOSTOR_CARD_PLANES,
    };
    use super::surface_maps::{
        mesh_surface_frame, papua_tropical_profile, terrain_albedo, SURFACE_TEX_RES,
    };
    use super::*;
    use crate::domain::services::cube_sphere::build_patch_geometry;
    use crate::domain::services::land_cover::{
        LandCoverClass, LandCoverMetadata, LandCoverPackage,
    };
    #[cfg(feature = "dem")]
    use crate::domain::services::planet_factory::PlanetFactory;
    #[cfg(feature = "dem")]
    use crate::domain::services::reference_frames::geodetic_to_terrain_lat_lon;
    #[cfg(feature = "dem")]
    use crate::domain::services::terrain_source::EarthTerrainSource;
    use crate::domain::services::terrain_source::{ElevationBounds, ProceduralTerrainSource};
    use crate::domain::services::vegetation::{
        tree_site_candidates, TREE_CANDIDATE_SALT, TREE_CANDIDATE_SIDE, TREE_CANDIDATE_SIDE_COARSE,
    };
    #[cfg(feature = "dem")]
    use crate::domain::value_objects::launch_site_coordinates::predefined_sites;
    use bevy_mesh::VertexAttributeValues;

    #[derive(Debug)]
    struct RiverTerrain;

    impl TerrainSource for RiverTerrain {
        fn height_m(&self, _latitude_deg: f64, _longitude_deg: f64) -> f64 {
            300.0
        }

        fn elevation_bounds_m(&self) -> ElevationBounds {
            ElevationBounds::new(300.0, 300.0)
        }

        fn moisture(&self, _latitude_deg: f64, _longitude_deg: f64) -> f64 {
            0.5
        }

        fn river_strength(&self, _latitude_deg: f64, _longitude_deg: f64) -> f64 {
            1.0
        }
    }

    /// A channel confined to the low-latitude half of the patch, so only part of
    /// the grid carries discharge.
    #[derive(Debug)]
    struct BandedRiverTerrain;

    impl TerrainSource for BandedRiverTerrain {
        fn height_m(&self, _latitude_deg: f64, _longitude_deg: f64) -> f64 {
            300.0
        }

        fn elevation_bounds_m(&self) -> ElevationBounds {
            ElevationBounds::new(300.0, 300.0)
        }

        fn river_strength(&self, latitude_deg: f64, _longitude_deg: f64) -> f64 {
            if latitude_deg < 21.0 {
                0.9
            } else {
                0.0
            }
        }
    }

    #[test]
    fn rock_vertices_are_darkened_toward_the_base() {
        let mut accum = MeshAccum::new();
        accum.push_rock(RockBody {
            center: DVec3::ZERO,
            up: DVec3::Y,
            radius: 1.0,
            aspect: DVec3::new(1.0, 0.8, 1.0),
            seed: 1,
            color: [0.4, 0.5, 0.6],
        });
        let mesh = accum.into_mesh();
        let Some(VertexAttributeValues::Float32x3(positions)) =
            mesh.attribute(Mesh::ATTRIBUTE_POSITION)
        else {
            panic!("rock must carry positions");
        };
        let Some(VertexAttributeValues::Float32x4(colors)) = mesh.attribute(Mesh::ATTRIBUTE_COLOR)
        else {
            panic!("rock must carry vertex colours");
        };
        let brightness = |color: &[f32; 4]| color[0] + color[1] + color[2];
        let supplied = 0.4 + 0.5 + 0.6;
        let max = colors.iter().map(brightness).fold(0.0f32, f32::max);
        let min = colors.iter().map(brightness).fold(f32::MAX, f32::min);
        assert!(
            max <= supplied + 1e-5,
            "the crown must not exceed the supplied colour"
        );
        assert!(min < max, "the embedded base must be darker than the crown");

        let lowest = positions
            .iter()
            .enumerate()
            .min_by(|a, b| a.1[1].total_cmp(&b.1[1]))
            .map(|(index, _)| index)
            .expect("rock has vertices");
        assert!(
            (brightness(&colors[lowest]) - min).abs() < 1e-6,
            "the lowest vertex must carry the darkest contact colour"
        );
    }

    #[test]
    fn rock_base_is_embedded_below_the_ground_plane() {
        let embed = 0.35;
        let vertical_radius = 0.8;
        let mut accum = MeshAccum::new();
        accum.push_rock(RockBody {
            center: DVec3::new(0.0, vertical_radius - embed, 0.0),
            up: DVec3::Y,
            radius: 1.0,
            aspect: DVec3::new(1.0, 0.8, 1.0),
            seed: 5,
            color: [0.5, 0.5, 0.5],
        });
        let mesh = accum.into_mesh();
        let Some(VertexAttributeValues::Float32x3(positions)) =
            mesh.attribute(Mesh::ATTRIBUTE_POSITION)
        else {
            panic!("rock must carry positions");
        };
        let lowest = positions
            .iter()
            .map(|position| position[1])
            .fold(f32::MAX, f32::min);
        assert!(
            lowest < 0.0,
            "the displaced base must sink below the ground plane, got {lowest}"
        );
    }

    #[test]
    fn rocks_are_non_spherical_and_vary_in_size_and_aspect() {
        let mut accum = MeshAccum::new();
        accum.push_rock(RockBody {
            center: DVec3::ZERO,
            up: DVec3::Y,
            radius: 1.0,
            aspect: DVec3::splat(1.0),
            seed: 7,
            color: [0.5, 0.5, 0.5],
        });
        let mesh = accum.into_mesh();
        let Some(VertexAttributeValues::Float32x3(positions)) =
            mesh.attribute(Mesh::ATTRIBUTE_POSITION)
        else {
            panic!("rock must carry positions");
        };
        let radii: Vec<f64> = positions
            .iter()
            .map(|position| {
                ((position[0] * position[0] + position[1] * position[1] + position[2] * position[2])
                    as f64)
                    .sqrt()
            })
            .collect();
        let max = radii.iter().copied().fold(f64::MIN, f64::max);
        let min = radii.iter().copied().fold(f64::MAX, f64::min);
        assert!(
            max - min > 0.05,
            "the displaced base shape must not be a sphere"
        );

        let source = ProceduralTerrainSource::new(99, 2_000.0, 800.0, 0);
        let bodies = find_rock_bodies(&source);
        assert!(bodies.len() > 1, "expected several rocks on a rocky patch");
        let first_radius = bodies[0].radius;
        let first_aspect = bodies[0].aspect.x / bodies[0].aspect.y;
        assert!(
            bodies
                .iter()
                .any(|body| (body.radius - first_radius).abs() > 1e-6),
            "rock sizes must vary within a patch"
        );
        assert!(
            bodies
                .iter()
                .any(|body| (body.aspect.x / body.aspect.y - first_aspect).abs() > 1e-6),
            "rock aspect ratios must vary within a patch"
        );
    }

    #[test]
    fn steeper_ground_accepts_more_rock_candidates() {
        let patch = TerrainPatch::for_direction(DVec3::new(0.3, 0.4, 1.0).normalize(), 12);
        let budget = scatter_count_for_level(ROCK_COUNT, patch.level);
        let gentle = rock_candidates(&patch, budget, |_, _| 2.0);
        let steep = rock_candidates(&patch, budget, |_, _| 40.0);
        assert!(
            steep.len() > gentle.len(),
            "steep ground must accept more rock candidates"
        );
        assert!(steep.len() <= budget, "candidates must respect the budget");
        assert!(
            rock_acceptance_probability(40.0) > rock_acceptance_probability(2.0),
            "acceptance must rise monotonically with slope"
        );
    }

    #[test]
    fn procedural_rock_geometry_is_deterministic() {
        let source = ProceduralTerrainSource::new(99, 2_000.0, 800.0, 0);
        let patch = TerrainPatch::for_direction(DVec3::new(0.3, 0.4, 1.0).normalize(), 12);

        let first = plan_rock_bodies(&source, &patch, 6_371_000.0, &DVec3::ZERO);
        let second = plan_rock_bodies(&source, &patch, 6_371_000.0, &DVec3::ZERO);
        assert_eq!(first.len(), second.len());
        for (a, b) in first.iter().zip(&second) {
            assert_eq!(a.seed, b.seed);
            assert_eq!(a.color, b.color);
            assert!((a.center - b.center).length() < 1e-9);
            assert!((a.radius - b.radius).abs() < 1e-12);
            assert!((a.aspect - b.aspect).length() < 1e-12);
        }

        let positions = |mesh: &Mesh| match mesh.attribute(Mesh::ATTRIBUTE_POSITION) {
            Some(VertexAttributeValues::Float32x3(values)) => values.clone(),
            _ => panic!("scatter mesh must carry positions"),
        };
        match (
            build_vegetation_mesh(&source, &patch, 6_371_000.0, &DVec3::ZERO),
            build_vegetation_mesh(&source, &patch, 6_371_000.0, &DVec3::ZERO),
        ) {
            (Some(a), Some(b)) => assert_eq!(positions(&a), positions(&b)),
            (None, None) => {}
            _ => panic!("repeat generation must agree"),
        }
    }

    #[test]
    fn rock_scatter_respects_lod_budget_and_patch_cap() {
        let source = ProceduralTerrainSource::new(99, 2_000.0, 800.0, 0);
        let direction = DVec3::new(0.3, 0.4, 1.0).normalize();
        for level in VEGETATION_MIN_PATCH_LEVEL..=16 {
            let patch = TerrainPatch::for_direction(direction, level);
            let budget = scatter_count_for_level(ROCK_COUNT, level);
            assert!(budget <= ROCK_COUNT);
            let candidates = rock_candidates(&patch, budget, |_, _| 60.0);
            assert!(
                candidates.len() <= budget,
                "L{level} rock candidates exceeded the budget"
            );
            let bodies = plan_rock_bodies(&source, &patch, 6_371_000.0, &DVec3::ZERO);
            assert!(
                bodies.len() <= budget * ROCK_MAX_LUMPS,
                "L{level} rock bodies exceeded the per-patch cap"
            );
        }

        // Rocks are accumulated into the single merged per-patch mesh; there is
        // no per-rock entity or separate draw path.
        let patch = TerrainPatch::for_direction(direction, VEGETATION_MIN_PATCH_LEVEL);
        if let Some(mesh) = build_vegetation_mesh(&source, &patch, 6_371_000.0, &DVec3::ZERO) {
            assert!(mesh.attribute(Mesh::ATTRIBUTE_POSITION).is_some());
        }
    }

    fn find_rock_bodies(source: &dyn TerrainSource) -> Vec<RockBody> {
        use crate::domain::services::cube_sphere::CubeFace;

        for face in CubeFace::ALL {
            for tile in 0..16u32 {
                for level in [12u32, 13, 14] {
                    let direction = face_uv_to_direction(face, tile as f64 / 16.0, 0.5);
                    let patch = TerrainPatch::for_direction(direction, level);
                    let bodies = plan_rock_bodies(source, &patch, 6_371_000.0, &DVec3::ZERO);
                    if bodies.len() > 3 {
                        return bodies;
                    }
                }
            }
        }
        Vec::new()
    }

    #[test]
    fn scatter_is_grounded_on_rendered_triangles_not_buried_by_lod() {
        let source = DenseFlatTerrain;
        let radius_m = 6_371_000.0;
        let direction = DVec3::new(0.3, 0.4, 1.0).normalize();
        let patch = TerrainPatch::for_direction(direction, 14);
        let mut geometry = build_patch_geometry(&patch, &source, radius_m, 33, 5.0);
        // A displayed LOD surface can differ from the continuous source. Move
        // it up far enough that the old scatter would be completely buried.
        for point in &mut geometry.positions {
            let position = DVec3::from_array(*point);
            *point = (position + position.normalize() * 30.0).to_array();
        }
        let anchor = patch.center_direction() * radius_m;
        let surface = prepare_patch_surface(&source, &patch, &geometry, radius_m, None, None, None);
        let (mesh, mesh_anchor) = surface.vegetation.expect("vegetated patch has scatter");
        let Some(VertexAttributeValues::Float32x3(positions)) =
            mesh.attribute(Mesh::ATTRIBUTE_POSITION)
        else {
            panic!("scatter has positions");
        };
        let mut exposed = 0;
        for point in positions {
            let position = mesh_anchor + DVec3::from_array(point.map(f64::from));
            let radial = position.normalize();
            if let Some(ground) = grounding::surface_radius(&patch, &geometry, radial) {
                if position.length() > ground {
                    exposed += 1;
                }
            }
        }
        assert!(
            exposed > positions.len() / 2,
            "most scatter vertices must remain above the displayed surface"
        );
        assert_eq!(
            source.height_m(0.0, 0.0),
            100.0,
            "visual grounding must not change the terrain source"
        );
        assert!(grounding::surface_radius(&patch, &geometry, anchor.normalize()).is_some());
    }

    #[test]
    fn river_mesh_follows_drainage_and_is_absent_without_channels() {
        let patch = TerrainPatch::for_direction(DVec3::new(0.3, 0.4, 1.0).normalize(), 12);

        let wet = RiverTerrain;
        let geometry = build_patch_geometry(&patch, &wet, 6_371_000.0, 17, 5.0);
        let mesh = build_river_mesh(&wet, &geometry, &DVec3::ZERO)
            .expect("a fully wet patch must produce a river ribbon");
        assert!(mesh.attribute(Mesh::ATTRIBUTE_COLOR).is_some());
        assert!(mesh.attribute(Mesh::ATTRIBUTE_UV_0).is_some());

        let dry = ProceduralTerrainSource::new(0, 0.0, 0.0, 0);
        let geometry = build_patch_geometry(&patch, &dry, 6_371_000.0, 17, 5.0);
        assert!(
            build_river_mesh(&dry, &geometry, &DVec3::ZERO).is_none(),
            "a patch with no drainage must not allocate a river ribbon"
        );
    }

    #[test]
    fn river_mesh_encodes_a_flow_direction_in_vertex_colour() {
        let patch = TerrainPatch::for_direction(DVec3::new(0.3, 0.4, 1.0).normalize(), 8);
        let source = BandedRiverTerrain;
        let geometry = build_patch_geometry(&patch, &source, 6_371_000.0, 17, 5.0);
        let mesh = build_river_mesh(&source, &geometry, &DVec3::ZERO)
            .expect("a partly wet patch must still produce a channel");
        let Some(VertexAttributeValues::Float32x4(colors)) = mesh.attribute(Mesh::ATTRIBUTE_COLOR)
        else {
            panic!("river mesh must carry vertex colours");
        };
        let mut saw_flow = false;
        for color in colors {
            assert!(
                (0.0..=1.0).contains(&color[1]) && (0.0..=1.0).contains(&color[2]),
                "encoded flow direction must stay in the unit range"
            );
            if (color[1] - 0.5).abs() > 1e-3 || (color[2] - 0.5).abs() > 1e-3 {
                saw_flow = true;
            }
        }
        assert!(
            saw_flow,
            "a channel with a strength gradient must carry a non-neutral flow direction"
        );
    }

    #[test]
    fn river_width_scales_with_discharge_and_stays_deterministic() {
        let patch = TerrainPatch::for_direction(DVec3::new(0.3, 0.4, 1.0).normalize(), 8);

        let wide_source = RiverTerrain;
        let wide_geometry = build_patch_geometry(&patch, &wide_source, 6_371_000.0, 17, 5.0);
        let wide = build_river_mesh(&wide_source, &wide_geometry, &DVec3::ZERO)
            .expect("a fully wet patch must produce a river ribbon");

        let banded_source = BandedRiverTerrain;
        let banded_geometry = build_patch_geometry(&patch, &banded_source, 6_371_000.0, 17, 5.0);
        let banded = build_river_mesh(&banded_source, &banded_geometry, &DVec3::ZERO)
            .expect("a partly wet patch must still produce a channel");
        let banded_repeat = build_river_mesh(&banded_source, &banded_geometry, &DVec3::ZERO)
            .expect("deterministic regeneration");

        // Discharge confines the ribbon: the banded channel covers fewer grid
        // cells than the fully wet patch. Each emitted cell is four vertices.
        assert_eq!(wide.count_vertices() % 4, 0);
        assert_eq!(banded.count_vertices() % 4, 0);
        assert!(
            banded.count_vertices() < wide.count_vertices(),
            "a confined channel must be narrower: {} vs {}",
            banded.count_vertices(),
            wide.count_vertices()
        );
        assert_eq!(
            banded.attribute(Mesh::ATTRIBUTE_POSITION),
            banded_repeat.attribute(Mesh::ATTRIBUTE_POSITION),
            "river geometry must be identical on repeated generation"
        );
    }

    #[test]
    fn patch_surfaces_produce_aligned_rgb_textures() {
        let src = ProceduralTerrainSource::new(99, 2_000.0, 800.0, 0);
        let patch = TerrainPatch::for_direction(DVec3::new(0.3, 0.4, 1.0).normalize(), 2);
        let geometry = build_patch_geometry(&patch, &src, 6_371_000.0, 33, 5.0);
        let (albedo, normal) =
            build_patch_surfaces(&src, &patch, &geometry, 6_371_000.0, None, None, None);
        assert_eq!(albedo.width(), SURFACE_TEX_RES);
        assert_eq!(albedo.height(), SURFACE_TEX_RES);
        assert_eq!(normal.width(), SURFACE_TEX_RES);
        assert_eq!(albedo.texture_descriptor.format, TextureFormat::Rgba8Unorm);
        // The stored data is the complete mip chain (base level plus every
        // halving), so Bevy can sample it without aliasing.
        assert!(
            albedo.texture_descriptor.mip_level_count > 1,
            "local terrain maps must ship a mip chain"
        );
        let expected_bytes: usize = (0..albedo.texture_descriptor.mip_level_count)
            .map(|level| {
                let size = (SURFACE_TEX_RES >> level).max(1) as usize;
                size * size * 4
            })
            .sum();
        assert_eq!(albedo.data.as_ref().unwrap().len(), expected_bytes);
        assert_eq!(
            normal.texture_descriptor.mip_level_count,
            albedo.texture_descriptor.mip_level_count
        );
        assert_eq!(normal.texture_descriptor.format, TextureFormat::Rgba8Unorm);
        for image in [&albedo, &normal] {
            let ImageSampler::Descriptor(sampler) = &image.sampler else {
                panic!("local terrain maps must use explicit filtered sampling");
            };
            assert_eq!(sampler.mag_filter, ImageFilterMode::Linear);
            assert_eq!(sampler.min_filter, ImageFilterMode::Linear);
            assert_eq!(sampler.mipmap_filter, ImageFilterMode::Linear);
            assert_eq!(sampler.anisotropy_clamp, 16);
        }

        let (repeat_albedo, repeat_normal) =
            build_patch_surfaces(&src, &patch, &geometry, 6_371_000.0, None, None, None);
        assert_eq!(albedo.data, repeat_albedo.data);
        assert_eq!(normal.data, repeat_normal.data);
    }

    #[test]
    fn terrain_albedo_preserves_source_biome_color_in_unorm_range() {
        let grass = terrain_albedo(surface_appearance(300.0, 0.6, 0.5, 5.0), Default::default());
        let rock = terrain_albedo(
            surface_appearance(1_500.0, 0.4, 0.5, 60.0),
            Default::default(),
        );

        for channel in grass.into_iter().chain(rock) {
            assert!((0.0..=1.0).contains(&channel));
        }
        assert!(grass[1] > grass[0]);
        assert!(rock[0] > grass[0]);
    }

    #[test]
    fn papua_tropical_profile_is_deterministic_and_source_input_bounded() {
        let coastal_lowland = papua_tropical_profile(-7.2, 139.4, 20.0, 0.9, 4.0);
        let repeat = papua_tropical_profile(-7.2, 139.4, 20.0, 0.9, 4.0);
        let highland = papua_tropical_profile(-7.2, 139.4, 2_000.0, 0.9, 4.0);
        let outside = papua_tropical_profile(35.0, 139.4, 20.0, 0.9, 4.0);

        assert_eq!(coastal_lowland, repeat);
        assert!((0.0..=1.0).contains(&coastal_lowland.tropical_lowland_unit));
        assert!((0.0..=1.0).contains(&coastal_lowland.wet_vegetation_unit));
        assert!(coastal_lowland.wet_vegetation_unit > highland.wet_vegetation_unit);
        assert_eq!(outside, Default::default());
    }

    #[test]
    fn river_strength_is_encoded_in_the_local_surface_map() {
        let source = RiverTerrain;
        let patch = TerrainPatch::for_direction(DVec3::new(0.3, 0.4, 1.0).normalize(), 12);
        let geometry = build_patch_geometry(&patch, &source, 6_371_000.0, 33, 5.0);
        let (albedo, normal) =
            build_patch_surfaces(&source, &patch, &geometry, 6_371_000.0, None, None, None);
        let center = ((SURFACE_TEX_RES as usize / 2) * SURFACE_TEX_RES as usize
            + SURFACE_TEX_RES as usize / 2)
            * 4;
        let albedo = albedo.data.as_ref().unwrap();
        let normal = normal.data.as_ref().unwrap();

        assert!(albedo[center + 2] > albedo[center + 1]);
        assert!(
            normal[center + 3] < 100,
            "river channels must be smoother than ground"
        );
    }

    #[test]
    fn residual_normal_is_neutral_for_a_flat_source() {
        let source = ProceduralTerrainSource::new(0, 0.0, 0.0, 0);
        let patch = TerrainPatch::for_direction(DVec3::new(0.3, 0.4, 1.0).normalize(), 12);
        let geometry = build_patch_geometry(&patch, &source, 6_371_000.0, 33, 5.0);
        let (_, normal) =
            build_patch_surfaces(&source, &patch, &geometry, 6_371_000.0, None, None, None);
        let data = normal.data.as_ref().unwrap();
        let center = ((SURFACE_TEX_RES as usize / 2) * SURFACE_TEX_RES as usize
            + SURFACE_TEX_RES as usize / 2)
            * 4;

        assert!((i16::from(data[center]) - 128).abs() <= 2);
        assert!((i16::from(data[center + 1]) - 128).abs() <= 2);
        assert!(data[center + 2] >= 252);
    }

    #[test]
    fn residual_normal_captures_detail_missing_from_a_coarse_mesh() {
        let source = ProceduralTerrainSource::new(99, 2_000.0, 800.0, 0);
        let patch = TerrainPatch::for_direction(DVec3::new(0.3, 0.4, 1.0).normalize(), 12);
        let geometry = build_patch_geometry(&patch, &source, 6_371_000.0, 33, 5.0);
        let (_, normal) =
            build_patch_surfaces(&source, &patch, &geometry, 6_371_000.0, None, None, None);
        let data = normal.data.as_ref().unwrap();
        let (texels, _) = data.as_chunks::<4>();

        assert!(
            texels.iter().any(|texel| {
                (i16::from(texel[0]) - 128).abs() > 0 || (i16::from(texel[1]) - 128).abs() > 0
            }),
            "a detailed source must encode non-neutral tangent-space normals for shader lighting"
        );
    }

    #[test]
    fn residual_normal_frame_uses_rendered_mesh_normals() {
        let geometry = crate::domain::services::cube_sphere::PatchGeometry {
            positions: vec![
                [0.0, 0.0, 1.0],
                [1.0, 0.0, 1.0],
                [0.0, 1.0, 1.0],
                [1.0, 1.0, 1.0],
            ],
            // Deliberately differ from the planar triangle normal. The map
            // frame must match the normal carried by the rendered mesh.
            normals: vec![[1.0, 0.0, 1.0]; 4],
            uvs: vec![],
            local_uvs: vec![],
            morph_deltas: vec![],
            indices: vec![],
        };

        let (_, _, normal) = mesh_surface_frame(&geometry, 0, 0, 2);
        assert!(normal.dot(DVec3::new(1.0, 0.0, 1.0).normalize()) > 0.999_999);
    }

    #[test]
    fn vertex_color_is_neutral_across_an_adjacent_lod_boundary() {
        use crate::domain::services::cube_sphere::CubeFace;

        let source = ProceduralTerrainSource::new(99, 2_000.0, 800.0, 0);
        let coarse = TerrainPatch {
            face: CubeFace::PosZ,
            level: 1,
            tile_x: 0,
            tile_y: 0,
        };
        // This child is the lower half of coarse patch's east neighbor, so its
        // west edge shares the coarse patch's east edge.
        let fine = TerrainPatch {
            face: CubeFace::PosZ,
            level: 2,
            tile_x: 2,
            tile_y: 0,
        };
        let coarse_geometry = build_patch_geometry(&coarse, &source, 6_371_000.0, 5, 5.0);
        let fine_geometry = build_patch_geometry(&fine, &source, 6_371_000.0, 5, 5.0);
        let coarse_surface = prepare_patch_surface(
            &source,
            &coarse,
            &coarse_geometry,
            6_371_000.0,
            None,
            None,
            None,
        );
        let fine_surface = prepare_patch_surface(
            &source,
            &fine,
            &fine_geometry,
            6_371_000.0,
            None,
            None,
            None,
        );

        for fine_j in [0, 2, 4] {
            let coarse_j = fine_j / 2;
            assert_eq!(
                coarse_surface.vertex_colors[coarse_j * 5 + 4],
                fine_surface.vertex_colors[fine_j * 5],
                "the shared source appearance must not depend on mesh LOD"
            );
        }
    }

    #[test]
    fn vegetation_atlas_has_transparent_and_opaque_regions() {
        let atlas = vegetation_atlas();
        assert_eq!(atlas.width(), VEGETATION_ATLAS_RES);
        assert_eq!(atlas.height(), VEGETATION_ATLAS_RES);
        let data = atlas.data.as_ref().expect("atlas must own its texels");
        let res = VEGETATION_ATLAS_RES as usize;

        // The foliage quadrants must contain both cut-out transparency and
        // opaque texels, or the alpha mask would render nothing.
        let grass_region = &data[0..(res / 2) * 4 * res / 2];
        let any_gap = grass_region
            .as_chunks::<4>()
            .0
            .iter()
            .any(|texel| texel[3] == 0);
        let any_blade = grass_region
            .as_chunks::<4>()
            .0
            .iter()
            .any(|texel| texel[3] == 255);
        assert!(
            any_gap && any_blade,
            "grass region needs shape, not a solid fill"
        );

        // The reserved patch used by boulders must be fully opaque.
        let ox = (OPAQUE_UV[0] * res as f32) as usize;
        let oy = (OPAQUE_UV[1] * res as f32) as usize;
        let opaque_index = (oy * res + ox) * 4;
        assert_eq!(data[opaque_index + 3], 255, "rock patch must be opaque");
    }

    /// A minified alpha mask needs a mip chain, and the transparent texels must
    /// carry the foliage colour rather than black. Without either, a distant
    /// canopy samples a random leaf/gap and the tiny uncovered gaps filter to
    /// black, which is exactly the dark-speck pattern that animated with the
    /// wind.
    #[test]
    fn vegetation_atlas_ships_mips_and_never_bleeds_black() {
        let atlas = vegetation_atlas();
        let res = VEGETATION_ATLAS_RES as usize;
        let levels = atlas.texture_descriptor.mip_level_count;
        assert!(
            levels > 1,
            "foliage atlas must have a mip chain, got {levels} level(s)"
        );
        assert_eq!(
            levels,
            u32::BITS - VEGETATION_ATLAS_RES.leading_zeros(),
            "atlas mip chain must run down to one texel"
        );

        let data = atlas.data.as_ref().expect("atlas must own its texels");
        let base_len = res * res * 4;
        let mut transparent = 0usize;
        for texel in data[..base_len].as_chunks::<4>().0 {
            if texel[3] == 0 {
                transparent += 1;
                assert_eq!(
                    [texel[0], texel[1], texel[2]],
                    [255, 255, 255],
                    "a transparent texel is black and will darken every filtered edge"
                );
            }
        }
        assert!(transparent > 0, "the atlas needs cut-out gaps to test");

        // The coarsest mip must still carry foliage colour, not be crushed to
        // black by the transparent background.
        let last = &data[data.len() - 4..];
        assert!(
            last[0] > 64 && last[1] > 64 && last[2] > 64,
            "coarsest atlas mip is nearly black: {last:?}"
        );
    }

    #[test]
    fn vegetation_atlas_carries_procedural_detail() {
        let atlas = vegetation_atlas();
        let data = atlas.data.as_ref().expect("atlas must own its texels");
        let res = VEGETATION_ATLAS_RES as usize;
        // Bark grain: the bark region must vary in colour (not flat white).
        let mut bark_min = 255u8;
        let mut bark_max = 0u8;
        for_each_region_texel(data, res, BARK_UV, |texel| {
            bark_min = bark_min.min(texel[0]);
            bark_max = bark_max.max(texel[0]);
        });
        assert!(
            bark_max - bark_min > 40,
            "bark region must carry visible grain (min {bark_min}, max {bark_max})"
        );

        // Foliage mottling: at least one opaque grass texel is not pure white.
        let mut any_tinted = false;
        for_each_region_texel(data, res, GRASS_UV, |texel| {
            any_tinted |= texel[3] > 0 && texel[0] < 240;
        });
        assert!(any_tinted, "foliage cells must carry procedural mottling");
    }

    /// Visit every texel of an atlas region `[u0, v0, u1, v1]`.
    fn for_each_region_texel(data: &[u8], res: usize, region: [f32; 4], mut f: impl FnMut(&[u8])) {
        let x0 = (region[0] * res as f32) as usize;
        let y0 = (region[1] * res as f32) as usize;
        let x1 = (region[2] * res as f32) as usize;
        let y1 = (region[3] * res as f32) as usize;
        for y in y0..y1 {
            for x in x0..x1 {
                let index = (y * res + x) * 4;
                f(&data[index..index + 4]);
            }
        }
    }

    fn surface_fields_metadata() -> crate::domain::services::surface_fields::SurfaceFieldsMetadata {
        crate::domain::services::surface_fields::SurfaceFieldsMetadata {
            body: "Earth".into(),
            coordinate_frame: "terrain-radial-degrees".into(),
            horizontal_datum: "WGS84".into(),
            vertical_datum: "not applicable".into(),
            source: "test".into(),
            source_urls: vec!["https://example.invalid/source.tif".into()],
            field_names: crate::domain::services::surface_fields::SURFACE_FIELD_NAMES
                .iter()
                .map(|name| name.to_string())
                .collect(),
            source_resolution_m: 30.0,
            nodata_policy: "zero".into(),
            source_sha256: "0".repeat(64),
            license: "test".into(),
            attribution: "test".into(),
            conversion_version: 2,
        }
    }

    fn surface_fields(
        water: u8,
        tree: u8,
    ) -> crate::domain::services::surface_fields::SurfaceFieldsPackage {
        surface_fields_with_canopy(water, tree, 0)
    }

    fn surface_fields_with_canopy(
        water: u8,
        tree: u8,
        canopy_height_m: u8,
    ) -> crate::domain::services::surface_fields::SurfaceFieldsPackage {
        crate::domain::services::surface_fields::SurfaceFieldsPackage::from_samples(
            2,
            2,
            -180.0,
            -90.0,
            180.0,
            90.0,
            surface_fields_metadata(),
            vec![
                water,
                tree,
                canopy_height_m,
                water,
                tree,
                canopy_height_m,
                water,
                tree,
                canopy_height_m,
                water,
                tree,
                canopy_height_m,
            ],
        )
        .expect("valid surface-field package")
    }

    #[derive(Debug)]
    struct DenseFlatTerrain;

    impl TerrainSource for DenseFlatTerrain {
        fn height_m(&self, _latitude_deg: f64, _longitude_deg: f64) -> f64 {
            100.0
        }
        fn elevation_bounds_m(&self) -> ElevationBounds {
            ElevationBounds::new(100.0, 100.0)
        }
        fn moisture(&self, _latitude_deg: f64, _longitude_deg: f64) -> f64 {
            0.8
        }
        fn vegetation_density(&self, _latitude_deg: f64, _longitude_deg: f64) -> f64 {
            1.0
        }
    }

    fn land_cover_metadata() -> LandCoverMetadata {
        LandCoverMetadata {
            body: "Earth".into(),
            coordinate_frame: "terrain-radial-degrees".into(),
            horizontal_datum: "WGS84".into(),
            source: "test".into(),
            source_resolution_m: 10.0,
            nodata_policy: "fallback".into(),
            source_sha256: "0".repeat(64),
            license: "test".into(),
            conversion_version: 1,
        }
    }

    #[test]
    fn measured_land_cover_suppresses_cover_and_stays_deterministic() {
        let source = DenseFlatTerrain;
        let patch = TerrainPatch::for_direction(DVec3::new(0.2, 0.3, 1.0).normalize(), 12);

        let without =
            build_vegetation_mesh_with_land_cover(&source, &patch, 6_371_000.0, &DVec3::ZERO, None)
                .expect("dense flat ground must grow vegetation");

        let water = LandCoverPackage::from_samples(
            2,
            2,
            -180.0,
            -90.0,
            180.0,
            90.0,
            land_cover_metadata(),
            vec![LandCoverClass::PermanentWater.code(); 4],
        )
        .expect("valid land-cover package");
        let with_a = build_vegetation_mesh_with_land_cover(
            &source,
            &patch,
            6_371_000.0,
            &DVec3::ZERO,
            Some(&water),
        );
        let with_b = build_vegetation_mesh_with_land_cover(
            &source,
            &patch,
            6_371_000.0,
            &DVec3::ZERO,
            Some(&water),
        );

        // Measured water cover removes canopy and ground-cover scatter, leaving
        // only exposed-rock geometry, so the merged mesh shrinks. Repeated
        // generation with the same package is identical.
        let without_vertices = without.count_vertices();
        let with_vertices = with_a.as_ref().map(Mesh::count_vertices).unwrap_or(0);
        assert!(
            with_vertices < without_vertices,
            "land cover must thin cover: {with_vertices} vs {without_vertices}"
        );
        assert_eq!(
            with_vertices,
            with_b.as_ref().map(Mesh::count_vertices).unwrap_or(0)
        );
    }

    #[test]
    fn measured_fields_clear_water_and_scale_tree_cover() {
        let source = DenseFlatTerrain;
        let patch = TerrainPatch::for_direction(DVec3::new(0.2, 0.3, 1.0).normalize(), 12);
        let base = scatter::build_grounded_vegetation_mesh(
            &source,
            &patch,
            6_371_000.0,
            &DVec3::ZERO,
            None,
            None,
            None,
        )
        .expect("dense flat ground must grow vegetation");
        let wet = surface_fields(100, 100);
        let cleared = scatter::build_grounded_vegetation_mesh(
            &source,
            &patch,
            6_371_000.0,
            &DVec3::ZERO,
            None,
            Some(&wet),
            None,
        );
        assert!(
            cleared.as_ref().map(Mesh::count_vertices).unwrap_or(0) < base.count_vertices(),
            "persistent water must clear scatter"
        );

        let open = surface_fields(0, 0);
        let open_mesh = scatter::build_grounded_vegetation_mesh(
            &source,
            &patch,
            6_371_000.0,
            &DVec3::ZERO,
            None,
            Some(&open),
            None,
        )
        .expect("zero tree cover must still keep ground cover");
        assert!(
            open_mesh.count_vertices() > 0,
            "grass must survive zero measured tree cover"
        );

        let forest = surface_fields(0, 100);
        let forest_mesh = scatter::build_grounded_vegetation_mesh(
            &source,
            &patch,
            6_371_000.0,
            &DVec3::ZERO,
            None,
            Some(&forest),
            None,
        )
        .expect("closed forest must grow trees");
        assert!(
            forest_mesh.count_vertices() > open_mesh.count_vertices(),
            "measured tree cover must add trees"
        );
    }

    #[test]
    fn measured_canopy_height_scales_tree_profiles() {
        let source = DenseFlatTerrain;
        let patch = TerrainPatch::for_direction(DVec3::new(0.2, 0.3, 1.0).normalize(), 14);
        let short_fields = surface_fields_with_canopy(0, 100, 10);
        let tall_fields = surface_fields_with_canopy(0, 100, 40);
        let build = |fields: &dyn SurfaceFieldsLookup| {
            scatter::build_grounded_vegetation_mesh(
                &source,
                &patch,
                6_371_000.0,
                &DVec3::ZERO,
                None,
                Some(fields),
                None,
            )
            .expect("closed forest must grow trees")
        };
        let short = build(&short_fields);
        let tall = build(&tall_fields);
        let max_radius = |mesh: &Mesh| match mesh.attribute(Mesh::ATTRIBUTE_POSITION) {
            Some(VertexAttributeValues::Float32x3(values)) => values
                .iter()
                .map(|position| bevy::math::Vec3::from_array(*position).length())
                .fold(f32::MIN, f32::max),
            _ => panic!("scatter mesh must carry positions"),
        };
        assert!(
            max_radius(&tall) > max_radius(&short) + 1.0,
            "measured canopy height must scale tree profiles"
        );
    }

    #[test]
    fn fully_vegetated_patch_stays_within_the_mesh_budget() {
        let source = DenseFlatTerrain;
        let patch = TerrainPatch::for_direction(DVec3::new(0.2, 0.3, 1.0).normalize(), 14);
        let start = std::time::Instant::now();
        let mesh = build_vegetation_mesh(&source, &patch, 6_371_000.0, &DVec3::ZERO)
            .expect("dense flat ground must grow vegetation");
        let elapsed = start.elapsed();
        let vertices = mesh.count_vertices() as u64;
        let indices = mesh
            .indices()
            .map(|indices| indices.len() as u64)
            .unwrap_or(0);
        let bytes = vertices * VEGETATION_BYTES_PER_VERTEX + indices * VEGETATION_BYTES_PER_INDEX;
        let budget_pct = bytes as f64 / MAX_VEGETATION_MESH_BYTES as f64 * 100.0;
        println!(
            "vegetation mesh telemetry: vertices={vertices} indices={indices} bytes={bytes} \
             budget_bytes={MAX_VEGETATION_MESH_BYTES} budget_used={budget_pct:.1}% \
             gen_time_us={}",
            elapsed.as_micros()
        );
        assert!(
            bytes <= MAX_VEGETATION_MESH_BYTES,
            "vegetated patch used {bytes} bytes over the reserved {MAX_VEGETATION_MESH_BYTES}"
        );
    }

    #[test]
    fn vegetation_respects_source_and_is_deterministic() {
        let src = ProceduralTerrainSource::new(99, 2_000.0, 800.0, 0);
        let patch = TerrainPatch::for_direction(DVec3::new(0.3, 0.4, 1.0).normalize(), 2);
        let a = build_vegetation_mesh(&src, &patch, 6_371_000.0, &DVec3::ZERO);
        let b = build_vegetation_mesh(&src, &patch, 6_371_000.0, &DVec3::ZERO);
        assert_eq!(a.is_some(), b.is_some());

        // Some patch on this planet must be vegetated (green land exists), and
        // the merged mesh must carry vertex colors and foliage UVs so it renders
        // opaque where intended and discards correctly elsewhere.
        use crate::domain::services::cube_sphere::CubeFace;
        let faces = [
            CubeFace::PosX,
            CubeFace::NegX,
            CubeFace::PosY,
            CubeFace::NegY,
            CubeFace::PosZ,
            CubeFace::NegZ,
        ];
        let mut found_veg = false;
        for face in faces {
            for t in 0..8u32 {
                let dir = face_uv_to_direction(face, t as f64 / 8.0, 0.5);
                let p = TerrainPatch::for_direction(dir, 2);
                if let Some(mesh) = build_vegetation_mesh(&src, &p, 6_371_000.0, &DVec3::ZERO) {
                    assert!(mesh.attribute(Mesh::ATTRIBUTE_COLOR).is_some());
                    assert!(mesh.attribute(Mesh::ATTRIBUTE_UV_0).is_some());
                    found_veg = true;
                    break;
                }
            }
            if found_veg {
                break;
            }
        }
        assert!(found_veg, "expected at least one vegetated patch");
    }

    #[test]
    fn far_field_vegetation_is_impostor_cards() {
        let source = DenseFlatTerrain;
        let dir = DVec3::new(0.3, 0.4, 1.0).normalize();
        let impostor_patch = TerrainPatch::for_direction(dir, VEGETATION_IMPOSTOR_MIN_PATCH_LEVEL);
        let impostor = build_vegetation_mesh(&source, &impostor_patch, 6_371_000.0, &DVec3::ZERO)
            .expect("dense flat ground must grow impostors");
        // Impostors are crossed cards only: no trunk/branch geometry, so the
        // vertex count is a whole number of cards.
        assert!(impostor.count_vertices() > 0);
        assert_eq!(impostor.count_vertices() % (IMPOSTOR_CARD_PLANES * 4), 0);
        let Some(VertexAttributeValues::Float32x2(uvs)) = impostor.attribute(Mesh::ATTRIBUTE_UV_0)
        else {
            panic!("impostor mesh must carry atlas coordinates");
        };
        // Every UV lands in a foliage cell, never the bark (trunk) cell.
        let in_conifer = |uv: &[f32; 2]| {
            uv[0] >= CONIFER_UV[0]
                && uv[0] <= CONIFER_UV[2]
                && uv[1] >= CONIFER_UV[1]
                && uv[1] <= CONIFER_UV[3]
        };
        let in_broadleaf = |uv: &[f32; 2]| {
            uv[0] >= BROADLEAF_UV[0]
                && uv[0] <= BROADLEAF_UV[2]
                && uv[1] >= BROADLEAF_UV[1]
                && uv[1] <= BROADLEAF_UV[3]
        };
        assert!(uvs.iter().all(|uv| in_conifer(uv) || in_broadleaf(uv)));

        // The full-tree gate keeps real trunk geometry (bark UVs) on the same
        // ground, so the two tiers are genuinely different representations.
        let full_patch = TerrainPatch::for_direction(dir, VEGETATION_MIN_PATCH_LEVEL);
        let full = build_vegetation_mesh(&source, &full_patch, 6_371_000.0, &DVec3::ZERO)
            .expect("dense flat ground must grow full trees");
        let Some(VertexAttributeValues::Float32x2(full_uvs)) = full.attribute(Mesh::ATTRIBUTE_UV_0)
        else {
            panic!("full mesh must carry atlas coordinates");
        };
        assert!(
            full_uvs
                .iter()
                .any(|uv| uv[0] >= BARK_UV[0] && uv[1] >= BARK_UV[1]),
            "full trees must keep bark-mapped trunk geometry"
        );
    }

    #[test]
    fn deterministic_vegetation_is_restricted_to_close_range_patches() {
        assert!(!supports_vegetation(
            VEGETATION_IMPOSTOR_MIN_PATCH_LEVEL - 1
        ));
        assert!(supports_vegetation(VEGETATION_IMPOSTOR_MIN_PATCH_LEVEL));
        // Impostors cover the gap below the full-tree gate; full geometry begins
        // at the full-tree level.
        const { assert!(VEGETATION_IMPOSTOR_MIN_PATCH_LEVEL < VEGETATION_MIN_PATCH_LEVEL) };
        assert!(vegetation_is_impostor_only(VEGETATION_MIN_PATCH_LEVEL - 1));
        assert!(!vegetation_is_impostor_only(VEGETATION_MIN_PATCH_LEVEL));
        const { assert!(MAX_IMPOSTOR_VEGETATION_MESH_BYTES > 0) };
        const { assert!(MAX_IMPOSTOR_VEGETATION_MESH_BYTES < MAX_COARSE_VEGETATION_MESH_BYTES) };
    }

    #[test]
    fn coarse_tree_lattice_is_bounded_and_nested() {
        // Coarse tree-only patches keep trees (no hard drop to zero) on a
        // reduced lattice whose sites nest inside the finer lattice, so
        // refining a patch never moves or removes a tree.
        let coarse_side = tree_side_for_level(VEGETATION_MIN_PATCH_LEVEL);
        let full_side = tree_side_for_level(VEGETATION_GROUND_COVER_MIN_PATCH_LEVEL);
        assert!(coarse_side > 0 && coarse_side <= TREE_CANDIDATE_SIDE_COARSE);
        assert!(full_side >= coarse_side);
        assert_eq!(full_side, TREE_CANDIDATE_SIDE);
        // Both sides divide the full side by a power of two, so the coarse
        // lattice is a strict subset of the finer one.
        assert_eq!(TREE_CANDIDATE_SIDE % coarse_side, 0);
        assert!((TREE_CANDIDATE_SIDE / coarse_side).is_power_of_two());
        // The coarse cap is at most the coarse lattice's candidate count.
        assert!(COARSE_TREE_BUDGET_CAP <= coarse_side * coarse_side);
        assert_eq!(full_side * full_side, FULL_TREE_BUDGET_CAP);
    }

    #[test]
    fn coarse_albedo_tier_is_bounded_and_hands_off_to_the_close_maps() {
        assert!(!supports_coarse_albedo(COARSE_ALBEDO_MIN_PATCH_LEVEL - 1));
        assert!(supports_coarse_albedo(COARSE_ALBEDO_MIN_PATCH_LEVEL));
        assert!(supports_coarse_albedo(COARSE_ALBEDO_MAX_PATCH_LEVEL));
        assert!(!supports_coarse_albedo(COARSE_ALBEDO_MAX_PATCH_LEVEL + 1));
        assert_eq!(
            COARSE_ALBEDO_MAX_PATCH_LEVEL + 1,
            LOCAL_SURFACE_MIN_PATCH_LEVEL,
            "the coarse tier must hand off exactly where the full map begins"
        );
    }

    #[test]
    fn local_surface_maps_are_restricted_to_close_range_patches() {
        assert!(!supports_local_surfaces(LOCAL_SURFACE_MIN_PATCH_LEVEL - 1));
        assert!(supports_local_surfaces(LOCAL_SURFACE_MIN_PATCH_LEVEL));
        // Trees persist one level coarser than ground cover, so zooming out
        // keeps recognisable vegetation instead of dropping it abruptly.
        const { assert!(VEGETATION_MIN_PATCH_LEVEL <= LOCAL_SURFACE_MIN_PATCH_LEVEL) };
        const { assert!(VEGETATION_GROUND_COVER_MIN_PATCH_LEVEL == LOCAL_SURFACE_MIN_PATCH_LEVEL + 1) };
        assert!(supports_vegetation(VEGETATION_GROUND_COVER_MIN_PATCH_LEVEL));
    }

    #[test]
    fn detail_texture_tiles_seamlessly_with_a_mip_chain() {
        let first = terrain_detail_texture();
        let second = terrain_detail_texture();
        assert_eq!(
            first.data, second.data,
            "detail texture must be deterministic"
        );
        assert_eq!(first.width(), TERRAIN_DETAIL_RES);
        assert_eq!(first.height(), TERRAIN_DETAIL_RES);
        assert!(first.texture_descriptor.mip_level_count > 1);
        let ImageSampler::Descriptor(sampler) = &first.sampler else {
            panic!("detail texture must use explicit sampling");
        };
        assert_eq!(sampler.address_mode_u, ImageAddressMode::Repeat);
        assert_eq!(sampler.address_mode_v, ImageAddressMode::Repeat);
        // The left and right edge columns must match for a seamless wrap. The
        // wrap is exact because every octave wraps at its own period.
        let data = first.data.as_ref().unwrap();
        let res = TERRAIN_DETAIL_RES as usize;
        for row in 0..res {
            let left = (row * res) * 4;
            let right = (row * res + res - 1) * 4;
            assert!(
                (data[left] as i32 - data[right] as i32).abs() <= 24,
                "row {row} does not wrap"
            );
        }
    }

    #[test]
    fn local_detail_weight_fades_across_three_lod_rings() {
        assert_eq!(local_detail_weight(LOCAL_SURFACE_MIN_PATCH_LEVEL - 1), 0.0);
        let near = local_detail_weight(LOCAL_SURFACE_MIN_PATCH_LEVEL);
        let mid = local_detail_weight(LOCAL_SURFACE_MIN_PATCH_LEVEL + 1);
        let full = local_detail_weight(LOCAL_SURFACE_MIN_PATCH_LEVEL + 2);
        assert!(near > 0.0 && near < mid, "detail must ramp continuously");
        assert!(mid < full, "detail must ramp continuously");
        assert_eq!(full, 1.0);
    }

    #[test]
    fn scatter_reaches_local_density_without_exceeding_patch_caps() {
        // Coarse patches keep the full tree budget (area density falls, but
        // trees never vanish), and only over-coarse levels shrink by area.
        for level in 11..=14 {
            assert_eq!(
                scatter_count_for_level(TREE_COUNT, level),
                128,
                "level {level} must keep the full tree budget"
            );
        }
        assert_eq!(scatter_count_for_level(TREE_COUNT, 15), 32);
        assert_eq!(
            scatter_count_for_level(ROCK_COUNT, VEGETATION_GROUND_COVER_MIN_PATCH_LEVEL),
            28
        );
    }

    /// Exercise the public Earth wrapper and resident data used at startup.
    /// Atlas corners distinguish plant geometry from rocks in the merged mesh.
    #[cfg(feature = "dem")]
    #[test]
    fn launch_site_scatter_remains_exposed_on_the_streamed_mesh() {
        let source = EarthTerrainSource::new();
        let site = predefined_sites::papua_indonesia_coastal_lowland();
        let earth = PlanetFactory::create_by_id(&site.planet_id).unwrap();
        let radius_m = f64::from(earth.radius_km) * 1_000.0;
        let (lat, lon) = geodetic_to_terrain_lat_lon(&site, &earth);
        let direction =
            crate::domain::services::reference_frames::terrain_lat_lon_to_body_fixed(lat, lon);
        let patch = TerrainPatch::for_direction(direction, 14);
        let geometry = build_patch_geometry(&patch, &source, radius_m, 33, 5.0);
        let surface = prepare_patch_surface(&source, &patch, &geometry, radius_m, None, None, None);
        let (mesh, anchor) = surface
            .vegetation
            .expect("launch-site vegetation must be generated");
        let Some(VertexAttributeValues::Float32x3(positions)) =
            mesh.attribute(Mesh::ATTRIBUTE_POSITION)
        else {
            panic!("scatter has positions");
        };
        let Some(VertexAttributeValues::Float32x2(uvs)) = mesh.attribute(Mesh::ATTRIBUTE_UV_0)
        else {
            panic!("scatter has atlas coordinates");
        };
        let mut exposed_grass = 0;
        let mut exposed_canopies = 0;
        for (point, uv) in positions.iter().zip(uvs) {
            let position = anchor + DVec3::from_array(point.map(f64::from));
            let Some(ground) = grounding::surface_radius(&patch, &geometry, position.normalize())
            else {
                continue;
            };
            if position.length() <= ground + 0.05 {
                continue;
            }
            if *uv == [GRASS_UV[0], GRASS_UV[1]] {
                exposed_grass += 1;
            }
            if *uv == [BROADLEAF_UV[0], BROADLEAF_UV[3]] || *uv == [CONIFER_UV[2], CONIFER_UV[1]] {
                exposed_canopies += 1;
            }
        }
        println!("Launch L14: {} vertices, {exposed_grass} exposed grass tops, {exposed_canopies} exposed canopy tops, river={}", positions.len(), surface.river.is_some());
        assert!(
            exposed_grass > 0,
            "grass is buried by the streamed geometry"
        );
        assert!(
            exposed_canopies > TREE_COUNT,
            "canopies are buried or patch-local spacing is incorrectly compared with face UV"
        );
    }

    #[cfg(feature = "dem")]
    #[test]
    fn launch_site_trees_survive_lod_refinement() {
        // With the real Earth source, a coarse tree must remain in place when
        // the patch refines. The gate reads level-independent signals, so the
        // coarse accepted set nests inside the finer one.
        let source = EarthTerrainSource::new();
        let site = predefined_sites::papua_indonesia_coastal_lowland();
        let earth = PlanetFactory::create_by_id(&site.planet_id).unwrap();
        let (lat, lon) = geodetic_to_terrain_lat_lon(&site, &earth);
        let direction =
            crate::domain::services::reference_frames::terrain_lat_lon_to_body_fixed(lat, lon);
        let density_at = |lat: f64, lon: f64| source.vegetation_density(lat, lon);
        let parent = TerrainPatch::for_direction(direction, VEGETATION_MIN_PATCH_LEVEL);
        let parent_sites = tree_site_candidates(
            &parent,
            tree_side_for_level(parent.level),
            TREE_CANDIDATE_SALT,
            |u, v| tree_site_gate(&source, &parent, &density_at, u, v),
        );
        assert!(
            !parent_sites.is_empty(),
            "the coarse launch-site patch must keep trees"
        );
        let mut child_sites = Vec::new();
        for child in parent.children() {
            child_sites.extend(tree_site_candidates(
                &child,
                tree_side_for_level(child.level),
                TREE_CANDIDATE_SALT,
                |u, v| tree_site_gate(&source, &child, &density_at, u, v),
            ));
        }
        for (u, v) in &parent_sites {
            assert!(
                child_sites
                    .iter()
                    .any(|(cu, cv)| (cu - u).abs() < 1e-12 && (cv - v).abs() < 1e-12),
                "coarse tree ({u}, {v}) must survive LOD refinement"
            );
        }
    }

    #[cfg(feature = "dem")]
    #[test]
    fn earth_launch_site_is_vegetated_at_close_lod() {
        let source = EarthTerrainSource::new();
        let site = predefined_sites::papua_indonesia_coastal_lowland();
        let earth = PlanetFactory::create_by_id(&site.planet_id).unwrap();
        let (latitude_deg, longitude_deg) = geodetic_to_terrain_lat_lon(&site, &earth);
        let density = source.vegetation_density(latitude_deg, longitude_deg);
        assert!(
            density >= TREE_MIN_DENSITY,
            "Papua launch lowland must be vegetated, got density {density}"
        );

        let lat = latitude_deg.to_radians();
        let lon = longitude_deg.to_radians();
        let direction = DVec3::new(lat.cos() * lon.cos(), lat.sin(), lat.cos() * lon.sin());
        for level in 12..=14 {
            let patch = TerrainPatch::for_direction(direction, level);
            let origin = direction * 6_371_000.0;
            let mesh = build_vegetation_mesh(&source, &patch, 6_371_000.0, &origin)
                .expect("the launch-site patch must produce a vegetation mesh");
            let Some(VertexAttributeValues::Float32x2(uvs)) = mesh.attribute(Mesh::ATTRIBUTE_UV_0)
            else {
                panic!("scatter must carry atlas coordinates");
            };
            let grass_cards = uvs
                .iter()
                .filter(|uv| **uv == [GRASS_UV[0], GRASS_UV[1]])
                .count();
            let tree_cards = uvs
                .iter()
                .filter(|uv| {
                    **uv == [BROADLEAF_UV[0], BROADLEAF_UV[3]]
                        || **uv == [CONIFER_UV[2], CONIFER_UV[1]]
                })
                .count();
            println!("Papua L{level}: cover={density:.3}, grass cards={grass_cards}, tree cards={tree_cards}");
            assert!(grass_cards > 0, "no grass at L{level}");
            assert!(tree_cards > 0, "no trees at L{level}");
        }
    }
    /// A surface that crosses sea level inside a patch, so the roughness law's
    /// seafloor and land branches both appear and the vertex field has to vary.
    #[derive(Debug)]
    struct CoastTerrain;

    impl TerrainSource for CoastTerrain {
        fn height_m(&self, latitude_deg: f64, _longitude_deg: f64) -> f64 {
            // 1 km of relief per degree of latitude, crossing sea level at 6 N
            // so the chosen equatorial patch pair spans both branches.
            (latitude_deg - 6.0) * 1_000.0
        }

        fn elevation_bounds_m(&self) -> ElevationBounds {
            ElevationBounds::new(-9_000.0, 9_000.0)
        }
    }

    /// Roughness must be a per-vertex field that agrees exactly on a shared patch
    /// edge. A per-patch constant was what turned the coastline into a
    /// patch-shaped staircase (TD-05), so this is the regression that matters.
    #[test]
    fn per_vertex_roughness_agrees_across_a_shared_patch_edge() {
        let source = CoastTerrain;
        let radius_m = 6_371_000.0;
        let level = 3;
        // Two tiles side by side on the PosZ face, sharing their north edge.
        let left = patch_at(level, 2, 4);
        let right = patch_at(level, 3, 4);
        let resolution = 9;
        let left_geometry = build_patch_geometry(&left, &source, radius_m, resolution, 20.0);
        let right_geometry = build_patch_geometry(&right, &source, radius_m, resolution, 20.0);
        let left_surface =
            prepare_patch_surface(&source, &left, &left_geometry, radius_m, None, None, None);
        let right_surface =
            prepare_patch_surface(&source, &right, &right_geometry, radius_m, None, None, None);

        // The per-vertex field must actually vary, or this test proves nothing.
        let roughness_of = |surface: &PreparedPatchSurface| -> Vec<f32> {
            surface.vertex_colors.iter().map(|color| color[1]).collect()
        };
        let left_values = roughness_of(&left_surface);
        let min = left_values.iter().copied().fold(f32::INFINITY, f32::min);
        let max = left_values
            .iter()
            .copied()
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            max - min > 0.2,
            "the per-vertex roughness must span the coast, got {min}..{max}"
        );

        let key = |position: &[f64; 3]| -> (i64, i64, i64) {
            (
                (position[0] * 1e3).round() as i64,
                (position[1] * 1e3).round() as i64,
                (position[2] * 1e3).round() as i64,
            )
        };
        let mut left_edge = std::collections::HashMap::new();
        for (index, position) in left_geometry.positions.iter().enumerate() {
            left_edge.insert(key(position), left_surface.vertex_colors[index][1]);
        }
        let mut shared = 0;
        for (index, position) in right_geometry.positions.iter().enumerate() {
            if let Some(left_value) = left_edge.get(&key(position)) {
                let right_value = right_surface.vertex_colors[index][1];
                assert_eq!(
                    *left_value, right_value,
                    "roughness steps across a shared edge vertex at {position:?}"
                );
                shared += 1;
            }
        }
        assert!(
            shared >= resolution,
            "expected the two patches to share an edge, found {shared} shared vertices"
        );
    }

    /// One patch of the two-by-two subdivision on the PosZ face.
    fn patch_at(level: u32, tile_x: u32, tile_y: u32) -> TerrainPatch {
        TerrainPatch {
            face: crate::domain::services::cube_sphere::CubeFace::PosZ,
            level,
            tile_x,
            tile_y,
        }
    }
}
