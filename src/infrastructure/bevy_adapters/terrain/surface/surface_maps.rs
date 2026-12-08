//! Per-patch surface maps: deterministic albedo, tangent-space normal, and
//! biome appearance derived from the shared authoritative `TerrainSource`.

use super::super::mips::{mip_chain_rgba8, MipFilter};
use super::{direction_to_lat_lon, face_uv_to_direction};
use crate::domain::services::cube_sphere::{PatchGeometry, TerrainPatch};
use crate::domain::services::land_cover::{LandCoverClass, LandCoverLookup};
use crate::domain::services::soil::{SoilLookup, SoilTexture};
use crate::domain::services::surface_fields::SurfaceFieldsLookup;
use crate::domain::services::terrain_source::{
    surface_appearance, with_river_appearance, TerrainSource,
};
use bevy::asset::RenderAssetUsages;
use bevy::image::{ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::math::DVec3;
use bevy::prelude::Image;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};

/// Texture resolution (texels per side) for close-patch surface maps. At the
/// finest ~10 km Earth tiles this retains material detail below 80 m per texel
/// without changing authoritative geometry or collision sampling.
pub(super) const SURFACE_TEX_RES: u32 = 128;
/// Blend a restrained amount of source micro-normal into the rendered mesh
/// normal. Macro slopes remain in mesh geometry; this map only adds grain.
const NORMAL_DETAIL_WEIGHT: f64 = 0.2;
const PAPUA_LATITUDE_MIN_DEG: f64 = -10.0;
const PAPUA_LATITUDE_MAX_DEG: f64 = 2.0;
const PAPUA_LONGITUDE_MIN_DEG: f64 = 128.0;
const PAPUA_LONGITUDE_MAX_DEG: f64 = 146.0;
const PAPUA_PROFILE_EDGE_DEG: f64 = 1.5;

/// Deterministic visual-only profile derived from the existing terrain source
/// samples. It is intentionally a broad regional approximation, not land-cover
/// data, and does not affect terrain geometry, collision, or streaming.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct PapuaTropicalProfile {
    pub(super) tropical_lowland_unit: f64,
    pub(super) wet_vegetation_unit: f64,
}

pub(super) fn papua_tropical_profile(
    latitude_deg: f64,
    longitude_deg: f64,
    height_m: f64,
    moisture_unit: f64,
    slope_deg: f64,
) -> PapuaTropicalProfile {
    let regional = interval_weight(latitude_deg, PAPUA_LATITUDE_MIN_DEG, PAPUA_LATITUDE_MAX_DEG)
        * interval_weight(
            longitude_deg,
            PAPUA_LONGITUDE_MIN_DEG,
            PAPUA_LONGITUDE_MAX_DEG,
        );
    let lowland = 1.0 - (height_m.max(0.0) / 1_400.0).clamp(0.0, 1.0);
    let gentle_ground = 1.0 - (slope_deg.max(0.0) / 38.0).clamp(0.0, 1.0);
    let wet = ((moisture_unit.clamp(0.0, 1.0) - 0.32) / 0.68).clamp(0.0, 1.0);
    PapuaTropicalProfile {
        tropical_lowland_unit: regional * lowland,
        wet_vegetation_unit: regional * lowland * gentle_ground * wet,
    }
}

pub(super) fn interval_weight(value: f64, min: f64, max: f64) -> f64 {
    let inside = (value - min).min(max - value);
    (inside / PAPUA_PROFILE_EDGE_DEG).clamp(0.0, 1.0)
}

/// Deterministic pseudo-noise used only to vary scatter silhouettes. Terrain
/// color comes exclusively from the shared `surface_appearance` authority.
pub(super) fn micro_noise(x: f64, y: f64, z: f64) -> f64 {
    let s = x.sin() * 12.9898 + y.sin() * 78.233 + z.sin() * 37.719;
    s - s.floor()
}

/// The one continuous material law used by both the close-range surface map and
/// the cheaper coarse albedo map. Keeping this in one place is what stops the
/// far and near materials from drifting apart at the LOD where they swap.
#[allow(clippy::too_many_arguments)]
fn sample_patch_material(
    latitude_deg: f64,
    longitude_deg: f64,
    elevation_m: f64,
    moisture: f64,
    zone_lat: f64,
    slope_deg: f64,
    river_strength: f64,
    land_cover: Option<&dyn LandCoverLookup>,
    soil: Option<&dyn SoilLookup>,
    fields: Option<&dyn SurfaceFieldsLookup>,
) -> ([f32; 3], f32) {
    let appearance = with_river_appearance(
        surface_appearance(elevation_m, moisture, zone_lat, slope_deg),
        river_strength,
    );
    let profile = papua_tropical_profile(
        latitude_deg,
        longitude_deg,
        elevation_m,
        moisture,
        slope_deg,
    );
    let [r, g, b, _] = terrain_albedo(appearance, profile);
    let class = land_cover.and_then(|cover| cover.sample_class(latitude_deg, longitude_deg));
    let (mut material, mut roughness) = match class {
        Some(class) => apply_land_cover_material([r, g, b], appearance.roughness, class),
        None => ([r, g, b], appearance.roughness),
    };
    if let Some(texture) = soil.and_then(|soil| soil.sample_texture(latitude_deg, longitude_deg)) {
        let weight = soil_material_weight(class, elevation_m, moisture);
        (material, roughness) = apply_soil_material(material, roughness, texture, weight);
    }
    if let Some(sample) =
        fields.and_then(|fields| fields.sample_fields(latitude_deg, longitude_deg))
    {
        (material, roughness) =
            apply_water_occurrence_material(material, roughness, sample.water_occurrence());
    }
    (material, roughness)
}

/// Build the per-patch albedo + residual tangent-space normal map from the
/// shared source. The normal map represents source detail missing from the
/// existing patch mesh rather than applying the complete terrain slope twice.
pub fn build_patch_surfaces(
    source: &dyn TerrainSource,
    patch: &TerrainPatch,
    geometry: &PatchGeometry,
    radius_m: f64,
    land_cover: Option<&dyn LandCoverLookup>,
    soil: Option<&dyn SoilLookup>,
    fields: Option<&dyn SurfaceFieldsLookup>,
) -> (Image, Image) {
    let res = SURFACE_TEX_RES as usize;
    let (u0, v0, u1, v1) = patch.uv_bounds();

    // Source samples remain worker-local. Their high-resolution normals provide
    // only residual detail relative to the already-generated terrain mesh.
    let mut h = vec![0.0f64; res * res];
    let mut appearance_h = vec![0.0f64; res * res];
    let mut lat = vec![0.0f64; res * res];
    let mut lon = vec![0.0f64; res * res];
    let mut positions = vec![DVec3::ZERO; res * res];
    let mut appearance_positions = vec![DVec3::ZERO; res * res];
    for j in 0..res {
        for i in 0..res {
            let u = u0 + (u1 - u0) * i as f64 / (res - 1) as f64;
            let v = v0 + (v1 - v0) * j as f64 / (res - 1) as f64;
            let dir = face_uv_to_direction(patch.face, u, v);
            let (la, lo) = direction_to_lat_lon(dir);
            let idx = j * res + i;
            lat[idx] = la;
            lon[idx] = lo;
            h[idx] = source.height_m(la, lo);
            positions[idx] = dir * (radius_m + h[idx]);
            // Appearance classification reads the natural surface: a graded
            // pad is flat geometry, not a new landform (TM-01).
            appearance_h[idx] = source.appearance_height_m(la, lo);
            appearance_positions[idx] = dir * (radius_m + appearance_h[idx]);
        }
    }

    let mut albedo = Vec::with_capacity(res * res * 4);
    let mut normal_data = Vec::with_capacity(res * res * 4);

    for j in 0..res {
        for i in 0..res {
            let idx = j * res + i;
            let la = lat[idx];
            let lo = lon[idx];
            let elevation_m = h[idx] - source.sea_level_height_m(la, lo);
            let moisture = source.moisture(la, lo);
            let zone = source.zone_lat(la);
            let (appearance_tangent_u, appearance_tangent_v) =
                grid_tangents(&appearance_positions, res, i, j);
            let source_normal = outward_normal(
                appearance_tangent_u.cross(appearance_tangent_v),
                appearance_positions[idx],
            );
            let (mesh_tangent_u, mesh_tangent_v, mesh_normal) =
                mesh_surface_frame(geometry, i, j, res);
            let source_slope_deg = source_normal
                .dot(appearance_positions[idx].normalize())
                .clamp(-1.0, 1.0)
                .acos()
                .to_degrees();
            let (material, roughness) = sample_patch_material(
                la,
                lo,
                elevation_m,
                moisture,
                zone,
                source_slope_deg,
                source.river_strength(la, lo),
                land_cover,
                soil,
                fields,
            );
            albedo.extend_from_slice(&[
                (material[0] * 255.0) as u8,
                (material[1] * 255.0) as u8,
                (material[2] * 255.0) as u8,
                255,
            ]);

            let tangent = (mesh_tangent_u - mesh_normal * mesh_normal.dot(mesh_tangent_u))
                .normalize_or_zero();
            let mut bitangent = mesh_normal.cross(tangent).normalize_or_zero();
            if bitangent.dot(mesh_tangent_v) < 0.0 {
                bitangent = -bitangent;
            }
            let detailed_normal = (mesh_normal * (1.0 - NORMAL_DETAIL_WEIGHT)
                + source_normal * NORMAL_DETAIL_WEIGHT)
                .normalize_or_zero();
            let local_normal = DVec3::new(
                detailed_normal.dot(tangent),
                detailed_normal.dot(bitangent),
                detailed_normal.dot(mesh_normal),
            )
            .normalize_or_zero();
            normal_data.extend_from_slice(&[
                ((local_normal.x * 0.5 + 0.5) * 255.0).round() as u8,
                ((local_normal.y * 0.5 + 0.5) * 255.0).round() as u8,
                ((local_normal.z * 0.5 + 0.5) * 255.0).round() as u8,
                (roughness.clamp(0.0, 1.0) * 255.0).round() as u8,
            ]);
        }
    }

    let extent = Extent3d {
        width: res as u32,
        height: res as u32,
        depth_or_array_layers: 1,
    };
    // Bevy does not generate mipmaps, so supply the chain here. Without it the
    // mip-filtering sampler aliases the source detail into shimmer as soon as a
    // patch is minified.
    let (albedo, albedo_levels) =
        mip_chain_rgba8(res as u32, res as u32, &albedo, MipFilter::Color);
    let (normal_data, normal_levels) =
        mip_chain_rgba8(res as u32, res as u32, &normal_data, MipFilter::Normal);
    let mut albedo_img = Image::new_uninit(
        extent,
        TextureDimension::D2,
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    albedo_img.data = Some(albedo);
    albedo_img.texture_descriptor.mip_level_count = albedo_levels;
    let mut normal_img = Image::new_uninit(
        extent,
        TextureDimension::D2,
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    normal_img.data = Some(normal_data);
    normal_img.texture_descriptor.mip_level_count = normal_levels;
    let sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        anisotropy_clamp: 16,
        ..Default::default()
    });
    albedo_img.sampler = sampler.clone();
    normal_img.sampler = sampler;
    (albedo_img, normal_img)
}

/// Measured land cover refines close-range presentation materials without
/// changing the authoritative biome albedo or any physical state. The target
/// colors are canonical class tints, not measured reflectance; they keep the
/// source's elevation, slope, river, and snow shading intact.
pub(super) fn apply_land_cover_material(
    albedo: [f32; 3],
    roughness: f32,
    class: LandCoverClass,
) -> ([f32; 3], f32) {
    const MEASURED_WEIGHT: f32 = 0.40;
    let (target, target_roughness) = match class {
        LandCoverClass::TreeCover => ([0.045, 0.105, 0.035], 0.95),
        LandCoverClass::Shrubland => ([0.105, 0.130, 0.055], 0.92),
        LandCoverClass::Grassland => ([0.155, 0.215, 0.070], 0.90),
        LandCoverClass::Cropland => ([0.190, 0.205, 0.085], 0.88),
        LandCoverClass::BuiltUp => ([0.280, 0.280, 0.270], 0.76),
        LandCoverClass::BareSparse => ([0.310, 0.270, 0.190], 0.86),
        LandCoverClass::SnowIce => ([0.800, 0.830, 0.860], 0.60),
        LandCoverClass::PermanentWater => ([0.018, 0.045, 0.070], 0.25),
        LandCoverClass::HerbaceousWetland => ([0.080, 0.120, 0.050], 0.88),
        LandCoverClass::Mangroves => ([0.035, 0.085, 0.035], 0.92),
        LandCoverClass::MossLichen => ([0.150, 0.170, 0.100], 0.86),
    };
    let mut blended = [0.0; 3];
    for channel in 0..3 {
        blended[channel] =
            albedo[channel] * (1.0 - MEASURED_WEIGHT) + target[channel] * MEASURED_WEIGHT;
        blended[channel] = blended[channel].clamp(0.0, 1.0);
    }
    (
        blended,
        roughness * (1.0 - MEASURED_WEIGHT) + target_roughness * MEASURED_WEIGHT,
    )
}

/// Measured soil texture modestly refines dry, bare, or sparsely vegetated
/// ground. The weight is presentation-only and deliberately small: soil
/// texture is a broad 250 m property, not a close-range reflectance map.
pub(super) fn soil_material_weight(
    class: Option<LandCoverClass>,
    elevation_m: f64,
    moisture_unit: f64,
) -> f32 {
    const MAX_WEIGHT: f32 = 0.28;
    // Presentation guard: never tint open water or below-sea-level surfaces
    // when no measured land-cover class is available.
    if elevation_m <= 0.0 {
        return 0.0;
    }
    let class_weight = match class {
        Some(LandCoverClass::BareSparse) => 1.0,
        Some(LandCoverClass::Cropland) => 0.35,
        Some(LandCoverClass::Grassland) => 0.30,
        Some(LandCoverClass::Shrubland) => 0.25,
        Some(LandCoverClass::MossLichen) => 0.25,
        Some(LandCoverClass::TreeCover) => 0.12,
        Some(LandCoverClass::BuiltUp) => 0.05,
        Some(LandCoverClass::HerbaceousWetland) => 0.05,
        Some(LandCoverClass::Mangroves) => 0.02,
        Some(LandCoverClass::SnowIce | LandCoverClass::PermanentWater) => 0.0,
        None => 0.8,
    };
    let dryness = (1.0 - moisture_unit.clamp(0.0, 1.0) * 0.75) as f32;
    MAX_WEIGHT * class_weight * dryness
}

/// Blend measured clay/sand/silt toward restrained canonical soil tints. Sand
/// is the palest and warmest, clay is darker and redder, and silt sits between
/// them. The authoritative biome, elevation, slope, and river shading remains
/// the base material.
pub(super) fn apply_soil_material(
    albedo: [f32; 3],
    roughness: f32,
    texture: SoilTexture,
    weight: f32,
) -> ([f32; 3], f32) {
    let clay = texture.clay();
    let sand = texture.sand();
    let silt = texture.silt();
    let target = [
        sand * 0.400 + clay * 0.290 + silt * 0.370,
        sand * 0.330 + clay * 0.180 + silt * 0.330,
        sand * 0.210 + clay * 0.120 + silt * 0.260,
    ];
    let target_roughness = sand * 0.92 + clay * 0.86 + silt * 0.90;
    let weight = weight.clamp(0.0, 0.30);
    let mut blended = [0.0; 3];
    for channel in 0..3 {
        blended[channel] =
            (albedo[channel] * (1.0 - weight) + target[channel] * weight).clamp(0.0, 1.0);
    }
    (
        blended,
        (roughness * (1.0 - weight) + target_roughness * weight).clamp(0.0, 1.0),
    )
}

/// Measured water occurrence darkens persistently wet ground toward a shallow
/// water tint. This is a presentation cue for lakes, reservoirs, and wide river
/// margins; it never creates geometry or changes any authoritative height.
pub(super) fn apply_water_occurrence_material(
    albedo: [f32; 3],
    roughness: f32,
    water_occurrence: f32,
) -> ([f32; 3], f32) {
    let weight = ((water_occurrence.clamp(0.0, 1.0) - 0.15) / 0.85).clamp(0.0, 1.0) * 0.55;
    if weight <= 0.0 {
        return (albedo, roughness);
    }
    let target = [0.020, 0.050, 0.080];
    let mut blended = [0.0; 3];
    for channel in 0..3 {
        blended[channel] =
            (albedo[channel] * (1.0 - weight) + target[channel] * weight).clamp(0.0, 1.0);
    }
    (blended, roughness * (1.0 - weight) + 0.18 * weight)
}

/// Convert the authoritative biome appearance into unpremultiplied linear color
/// for the terrain's complete source-derived albedo map.
pub(super) fn terrain_albedo(
    appearance: crate::domain::services::terrain_source::SurfaceAppearance,
    profile: PapuaTropicalProfile,
) -> [f32; 4] {
    // Papua's humid lowlands bias existing source-derived material toward wet,
    // deeply vegetated soil. This leaves slope/river/rock classification intact.
    let wet_soil = [0.055, 0.18, 0.045];
    let blend = profile.wet_vegetation_unit as f32 * 0.38;
    [
        (appearance.albedo[0] * (1.0 - blend) + wet_soil[0] * blend).clamp(0.0, 1.0),
        (appearance.albedo[1] * (1.0 - blend) + wet_soil[1] * blend).clamp(0.0, 1.0),
        (appearance.albedo[2] * (1.0 - blend) + wet_soil[2] * blend).clamp(0.0, 1.0),
        1.0,
    ]
}

pub(super) fn grid_tangents(
    points: &[DVec3],
    resolution: usize,
    i: usize,
    j: usize,
) -> (DVec3, DVec3) {
    let idx = |x: usize, y: usize| y * resolution + x;
    let tangent_u = if i == 0 {
        points[idx(1, j)] - points[idx(0, j)]
    } else if i + 1 == resolution {
        points[idx(i, j)] - points[idx(i - 1, j)]
    } else {
        points[idx(i + 1, j)] - points[idx(i - 1, j)]
    };
    let tangent_v = if j == 0 {
        points[idx(i, 1)] - points[idx(i, 0)]
    } else if j + 1 == resolution {
        points[idx(i, j)] - points[idx(i, j - 1)]
    } else {
        points[idx(i, j + 1)] - points[idx(i, j - 1)]
    };
    (tangent_u, tangent_v)
}

pub(super) fn outward_normal(normal: DVec3, position: DVec3) -> DVec3 {
    let normal = normal.normalize_or_zero();
    if normal.dot(position) < 0.0 {
        -normal
    } else {
        normal
    }
}

pub(super) fn mesh_surface_frame(
    geometry: &PatchGeometry,
    texture_i: usize,
    texture_j: usize,
    texture_resolution: usize,
) -> (DVec3, DVec3, DVec3) {
    // Grid vertices precede the skirt ring. Its count solves
    // `vertices = resolution^2 + 4 * (resolution - 1)`.
    let mesh_resolution = ((geometry.positions.len() + 8) as f64).sqrt() as usize - 2;
    let mesh_extent = (mesh_resolution - 1) as f64;
    let u = texture_i as f64 / (texture_resolution - 1) as f64 * mesh_extent;
    let v = texture_j as f64 / (texture_resolution - 1) as f64 * mesh_extent;
    let i = u.floor().min(mesh_extent - 1.0) as usize;
    let j = v.floor().min(mesh_extent - 1.0) as usize;
    let fu = u - i as f64;
    let fv = v - j as f64;
    let point = |x: usize, y: usize| DVec3::from_array(geometry.positions[y * mesh_resolution + x]);
    let p00 = point(i, j);
    let p10 = point(i + 1, j);
    let p01 = point(i, j + 1);
    let p11 = point(i + 1, j + 1);
    let tangent_u = (p10 - p00) * (1.0 - fv) + (p11 - p01) * fv;
    let tangent_v = (p01 - p00) * (1.0 - fu) + (p11 - p10) * fu;
    let position = (p00 * (1.0 - fu) + p10 * fu) * (1.0 - fv) + (p01 * (1.0 - fu) + p11 * fu) * fv;
    let normal = |x: usize, y: usize| DVec3::from_array(geometry.normals[y * mesh_resolution + x]);
    let mesh_normal = (normal(i, j) * (1.0 - fu) + normal(i + 1, j) * fu) * (1.0 - fv)
        + (normal(i, j + 1) * (1.0 - fu) + normal(i + 1, j + 1) * fu) * fv;
    (tangent_u, tangent_v, outward_normal(mesh_normal, position))
}

/// Readable coarse-albedo map resolution. This map is a presentation tint over
/// the global imagery at LODs below the close-range surface-map gate, so a few
/// kilometres per texel is enough to break a flat wash without inflating the
/// patch budget or worker time.
pub(super) const COARSE_ALBEDO_TEX_RES: u32 = 32;

/// Build a low-resolution source-derived albedo map for the mid-distance band.
///
/// The close-range map is intentionally reserved for LOD 11+ because it carries
/// normals and a full 128² material sample. At 5–50 km the same geography still
/// needs material variation, but only colour; this 32² map is that bounded,
/// cached tier. It is a tint over the global imagery, never a replacement.
pub fn build_patch_coarse_albedo(
    source: &dyn TerrainSource,
    patch: &TerrainPatch,
    land_cover: Option<&dyn LandCoverLookup>,
    soil: Option<&dyn SoilLookup>,
    fields: Option<&dyn SurfaceFieldsLookup>,
) -> Image {
    let res = COARSE_ALBEDO_TEX_RES as usize;
    let (u0, v0, u1, v1) = patch.uv_bounds();
    let mut albedo = Vec::with_capacity(res * res * 4);
    for j in 0..res {
        for i in 0..res {
            let u = u0 + (u1 - u0) * i as f64 / (res - 1) as f64;
            let v = v0 + (v1 - v0) * j as f64 / (res - 1) as f64;
            let direction = face_uv_to_direction(patch.face, u, v);
            let (latitude_deg, longitude_deg) = direction_to_lat_lon(direction);
            // Coarse colour must describe the same scale the mesh shows. The
            // full-detail height field is intentionally not sampled here: its
            // 250 m octaves alias in a 32² map and would put colour detail on
            // ground whose geometry has faded it out. Overview height/slope are
            // the stable mid-distance field.
            let height_m = source.overview_height_m(latitude_deg, longitude_deg);
            let elevation_m = height_m - source.sea_level_height_m(latitude_deg, longitude_deg);
            let slope_deg = source.overview_slope_deg(latitude_deg, longitude_deg);
            // No hydrology term: the 32² map cannot resolve a ~200 m channel,
            // and sampling river strength builds erosion tiles for every
            // mid-distance patch. That work belongs to the close-range map.
            let (material, _) = sample_patch_material(
                latitude_deg,
                longitude_deg,
                elevation_m,
                source.overview_moisture(latitude_deg, longitude_deg),
                source.zone_lat(latitude_deg),
                slope_deg,
                0.0,
                land_cover,
                soil,
                fields,
            );
            albedo.extend_from_slice(&[
                (material[0] * 255.0) as u8,
                (material[1] * 255.0) as u8,
                (material[2] * 255.0) as u8,
                255,
            ]);
        }
    }
    let (data, levels) = mip_chain_rgba8(
        COARSE_ALBEDO_TEX_RES,
        COARSE_ALBEDO_TEX_RES,
        &albedo,
        MipFilter::Color,
    );
    let mut image = Image::new_uninit(
        Extent3d {
            width: COARSE_ALBEDO_TEX_RES,
            height: COARSE_ALBEDO_TEX_RES,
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
        address_mode_u: bevy::image::ImageAddressMode::ClampToEdge,
        address_mode_v: bevy::image::ImageAddressMode::ClampToEdge,
        ..Default::default()
    });
    image
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::services::terrain_source::{ElevationBounds, ProceduralTerrainSource};

    /// A source that only implements the overview path. Full-detail and
    /// hydrology sampling panic, so any regression that pushes the coarse tier
    /// back onto the authoritative surface fails here instead of on the device.
    #[derive(Debug)]
    struct OverviewOnlySource;

    impl TerrainSource for OverviewOnlySource {
        fn height_m(&self, _: f64, _: f64) -> f64 {
            panic!("the coarse tier must not sample the full height field");
        }
        fn elevation_bounds_m(&self) -> ElevationBounds {
            ElevationBounds::new(0.0, 100.0)
        }
        fn overview_height_m(&self, _: f64, _: f64) -> f64 {
            50.0
        }
        fn overview_moisture(&self, _: f64, _: f64) -> f64 {
            0.5
        }
        fn overview_slope_deg(&self, _: f64, _: f64) -> f64 {
            5.0
        }
        fn river_strength(&self, _: f64, _: f64) -> f64 {
            panic!("the coarse tier must not build hydrology tiles");
        }
    }

    #[test]
    fn coarse_albedo_stays_on_the_overview_path() {
        let patch = TerrainPatch::for_direction(DVec3::new(0.3, 0.4, 1.0).normalize(), 6);
        let image = build_patch_coarse_albedo(&OverviewOnlySource, &patch, None, None, None);
        assert_eq!(image.texture_descriptor.size.width, COARSE_ALBEDO_TEX_RES);
    }

    #[test]
    fn coarse_albedo_is_bounded_and_ships_a_mip_chain() {
        let source = ProceduralTerrainSource::new(7, 1_200.0, 400.0, 0);
        let patch = TerrainPatch::for_direction(DVec3::new(0.3, 0.4, 1.0).normalize(), 6);
        let image = build_patch_coarse_albedo(&source, &patch, None, None, None);
        assert_eq!(image.texture_descriptor.size.width, COARSE_ALBEDO_TEX_RES);
        assert_eq!(image.texture_descriptor.size.height, COARSE_ALBEDO_TEX_RES);
        assert!(
            image.texture_descriptor.mip_level_count > 1,
            "the coarse map must not alias when minified"
        );
        let data = image.data.as_ref().expect("coarse albedo data");
        let mut expected_bytes = 0u64;
        let mut side = COARSE_ALBEDO_TEX_RES;
        for _ in 0..image.texture_descriptor.mip_level_count {
            expected_bytes += u64::from(side) * u64::from(side) * 4;
            side = (side / 2).max(1);
        }
        assert_eq!(data.len() as u64, expected_bytes);
        let first = &data[..4];
        assert!(
            data.chunks_exact(4).any(|pixel| pixel != first),
            "a flat map would not add the variation this tier exists for"
        );
    }

    #[test]
    fn measured_land_cover_tints_are_bounded_and_class_specific() {
        let (forest, forest_roughness) =
            apply_land_cover_material([0.5, 0.5, 0.5], 0.5, LandCoverClass::TreeCover);
        let (water, water_roughness) =
            apply_land_cover_material([0.5, 0.5, 0.5], 0.5, LandCoverClass::PermanentWater);
        let (snow, snow_roughness) =
            apply_land_cover_material([0.5, 0.5, 0.5], 0.5, LandCoverClass::SnowIce);
        for channel in forest.into_iter().chain(water).chain(snow) {
            assert!((0.0..=1.0).contains(&channel));
        }
        assert!(forest[1] > forest[0] && forest[1] > forest[2]);
        assert!(water.iter().sum::<f32>() < forest.iter().sum::<f32>());
        assert!(snow.iter().sum::<f32>() > forest.iter().sum::<f32>());
        assert!(forest_roughness > water_roughness);
        assert!(snow_roughness < forest_roughness);
    }

    #[test]
    fn measured_soil_texture_tints_dry_ground_within_a_restrained_budget() {
        let sand = SoilTexture::from_percentages(5.0, 85.0, 10.0);
        let clay = SoilTexture::from_percentages(70.0, 10.0, 20.0);
        let dry_weight = soil_material_weight(Some(LandCoverClass::BareSparse), 120.0, 0.1);
        let wet_weight = soil_material_weight(Some(LandCoverClass::BareSparse), 120.0, 0.9);
        assert!(dry_weight > wet_weight);
        assert!(dry_weight <= 0.30);
        assert_eq!(
            soil_material_weight(Some(LandCoverClass::PermanentWater), -20.0, 0.0),
            0.0
        );
        assert_eq!(
            soil_material_weight(Some(LandCoverClass::SnowIce), 1_000.0, 0.0),
            0.0
        );
        assert_eq!(soil_material_weight(None, -5.0, 0.0), 0.0);

        let (sandy, sandy_roughness) = apply_soil_material([0.4, 0.4, 0.4], 0.5, sand, dry_weight);
        let (clayey, clayey_roughness) =
            apply_soil_material([0.4, 0.4, 0.4], 0.5, clay, dry_weight);
        for channel in sandy.into_iter().chain(clayey) {
            assert!((0.0..=1.0).contains(&channel));
        }
        assert!(sandy[0] > clayey[0]);
        assert!(sandy[1] > clayey[1]);
        assert!(sandy_roughness > clayey_roughness);
        // The effect stays modest relative to the untouched base material.
        assert!((sandy[0] - 0.4).abs() < 0.16);
    }

    #[test]
    fn measured_water_occurrence_darkens_only_persistently_wet_ground() {
        let dry = apply_water_occurrence_material([0.4, 0.35, 0.25], 0.8, 0.0);
        assert_eq!(dry.0, [0.4, 0.35, 0.25]);
        let damp = apply_water_occurrence_material([0.4, 0.35, 0.25], 0.8, 0.4);
        let wet = apply_water_occurrence_material([0.4, 0.35, 0.25], 0.8, 1.0);
        assert!(wet.0.iter().sum::<f32>() < damp.0.iter().sum::<f32>());
        assert!(damp.0.iter().sum::<f32>() < dry.0.iter().sum::<f32>());
        assert!(wet.0[2] / wet.0[0] > dry.0[2] / dry.0[0]);
        assert!(wet.1 < dry.1);
        for channel in wet.0.into_iter().chain(damp.0) {
            assert!((0.0..=1.0).contains(&channel));
        }
    }
}
