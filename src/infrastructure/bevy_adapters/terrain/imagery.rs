//! Earth imagery streaming and material upgrade (presentation-only).
//!
//! Imagery follows the existing terrain patch visibility: only published
//! patches request imagery, obsolete requests are cancelled, and imagery is
//! evicted with its patch. Geometry keeps priority: imagery is admitted within
//! its own bounded budget and never blocks terrain geometry or collision.
//! Imagery is never a terrain-height, altitude, or physics authority.

use crate::domain::services::cube_sphere::TerrainPatch;
use crate::domain::services::imagery_package::{
    EarthImageryPackage, ImageryResolution, GLOBAL_OVERVIEW_FILE,
};
use crate::domain::services::imagery_tiles::cube_face_name;
use crate::domain::services::reference_frames::body_fixed_to_planet_inertial_rotation;
use crate::domain::value_objects::imagery_manifest::{EarthImageryManifest, ImageryLocalRegion};
use crate::infrastructure::bevy_adapters::entity_components::PlanetComponent;
use crate::infrastructure::bevy_adapters::ephemeris::EphemerisSnapshot;
use crate::infrastructure::bevy_adapters::rendering::cloud_assets::CloudNoiseBinding;
use crate::infrastructure::bevy_adapters::rendering::materials::CloudShadow;
use crate::infrastructure::bevy_adapters::rocket::presentation::PresentationBodyRotation;
use crate::infrastructure::bevy_adapters::terrain::diagnostics::TerrainDiagnosticMode;
use crate::infrastructure::bevy_adapters::terrain::mips::{mip_chain_rgba8, MipFilter};
use crate::infrastructure::bevy_adapters::terrain::render::{
    body_texture_anchor, build_terrain_material, ImageryBlend, TerrainDiagnosticUniform,
    TerrainMaterial, TerrainOcclusionConfig, TerrainPatchRenderState,
};
use crate::infrastructure::bevy_adapters::terrain::streaming::TerrainStreamingResource;
use crate::infrastructure::bevy_adapters::terrain::surface::LAYER_HEIGHT_CONTRAST;
use bevy::asset::{AssetServer, Handle, LoadState};
use bevy::image::Image;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

/// Manifest that describes the imagery package layout and provenance.
const EARTH_IMAGERY_MANIFEST: &str =
    include_str!("../../../../assets/configs/terrain/earth_imagery_v1.ron");
/// Texture residency for a produced 256² RGBA tile, including the full mip chain.
/// CPU-side image data may additionally mirror these bytes until asset release.
const IMAGERY_TILE_BYTES: u64 = (4 * 256 * 256 - 1) * 4 / 3;

/// Capture-only switch for the regional imagery colour match. `off` (or `0`,
/// `false`, `none`) installs regional tiles without their measured linear gain,
/// which is what the before/after frame for TD-03 needs. Any other value keeps
/// the declared correction, so production behaviour is the default.
pub const IMAGERY_COLOR_MATCH_ENV: &str = "COSMIC_SYSTEMS_IMAGERY_COLOR_MATCH";

/// Imagery streaming configuration. Disabled or absent imagery falls back to
/// the existing global albedo without touching terrain or collision data.
#[derive(Resource)]
pub(crate) struct TerrainImageryConfig {
    pub(crate) enabled: bool,
    /// Apply each region's declared linear colour match at tile install. A
    /// capture may turn this off to isolate the correction; it never changes
    /// terrain, collision, altitude, or physics.
    pub(crate) color_match: bool,
    /// Asset-relative package root, under `assets/`.
    pub(crate) asset_root: String,
    pub(crate) budget_bytes: u64,
    pub(crate) max_uploads_per_frame: usize,
}

impl Default for TerrainImageryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            color_match: true,
            asset_root: "large_files/terrain/earth_imagery_v1".into(),
            budget_bytes: 64 * 1024 * 1024,
            max_uploads_per_frame: 4,
        }
    }
}

impl TerrainImageryConfig {
    /// The default configuration with the capture-only colour-match switch
    /// applied from the environment.
    pub(crate) fn from_environment() -> Self {
        let mut config = Self::default();
        if let Ok(value) = std::env::var(IMAGERY_COLOR_MATCH_ENV) {
            config.color_match = parse_color_match_switch(&value);
        }
        config
    }
}

/// `false` only for an explicit off value; an absent or unrecognised value
/// keeps the correction so a typo cannot silently change production imagery.
fn parse_color_match_switch(value: &str) -> bool {
    !matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "off" | "0" | "false" | "none" | "disabled"
    )
}

/// Cadence-limited imagery residency snapshot folded into terrain streaming
/// metrics.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ImageryMetrics {
    pub(crate) resident_tiles: usize,
    pub(crate) pending_tiles: usize,
    pub(crate) resident_mib: f64,
    pub(crate) budget_mib: f64,
    pub(crate) evicted_tiles: u64,
}

/// Resolved imagery state owned by the terrain streaming lifecycle.
#[derive(Resource, Default)]
pub(crate) struct TerrainImageryResource {
    package: Option<EarthImageryPackage>,
    /// The package's high-resolution global overview, used as Earth's global
    /// albedo fallback so uncovered patches are not limited by the tiny catalog
    /// texture. Loaded only when the package verifies.
    overview: Option<Handle<Image>>,
    handles: HashMap<TerrainPatch, Handle<Image>>,
    pending: BTreeSet<TerrainPatch>,
    ready: BTreeSet<TerrainPatch>,
    resident_bytes: u64,
    budget_bytes: u64,
    evictions: u64,
}

impl TerrainImageryResource {
    /// The ready imagery tile for a geometry patch, resolved through the package.
    /// A fine geometry patch uses the most detailed produced tile at or coarser
    /// than its level, so the imagery key is not the geometry patch itself.
    pub(crate) fn imagery_for_patch(&self, patch: TerrainPatch) -> Option<&Handle<Image>> {
        let package = self.package.as_ref()?;
        let ImageryResolution::Detailed { patch: tile, .. } = package.resolve(&patch) else {
            return None;
        };
        if !self.ready.contains(&tile) {
            return None;
        }
        self.handles.get(&tile)
    }

    /// The local imagery region a patch's footprint overlaps, if the package is
    /// loaded. The renderer needs it while no tile is ready as well, so the
    /// cross-fade band is already known on the first upgrade frame.
    pub(crate) fn region_for_patch(&self, patch: TerrainPatch) -> Option<&ImageryLocalRegion> {
        self.package.as_ref()?.region_for_patch(&patch)
    }

    /// The package's verified global overview, if loaded. Earth's terrain
    /// material prefers this over the catalog albedo so every patch starts from
    /// the best available global image.
    pub(crate) fn global_overview(&self) -> Option<&Handle<Image>> {
        self.overview.as_ref()
    }

    pub(crate) fn metrics(&self) -> ImageryMetrics {
        ImageryMetrics {
            resident_tiles: self.ready.len(),
            pending_tiles: self.pending.len(),
            resident_mib: self.resident_bytes as f64 / (1024.0 * 1024.0),
            budget_mib: self.budget_bytes as f64 / (1024.0 * 1024.0),
            evicted_tiles: self.evictions,
        }
    }
}

/// Load the imagery package once. A missing, invalid, or unverified package is
/// reported and Earth keeps its existing global albedo.
pub(crate) fn load_earth_imagery_package(
    config: Res<TerrainImageryConfig>,
    asset_server: Res<AssetServer>,
    mut imagery: ResMut<TerrainImageryResource>,
) {
    imagery.budget_bytes = config.budget_bytes;
    if !config.enabled {
        info!(target: "terrain_imagery", "Earth imagery is disabled; using global albedo fallback");
        return;
    }
    let manifest = match EarthImageryManifest::from_ron(EARTH_IMAGERY_MANIFEST) {
        Ok(manifest) => manifest,
        Err(error) => {
            info!(target: "terrain_imagery", "Earth imagery unavailable; using global albedo fallback: {error}");
            return;
        }
    };
    let root = PathBuf::from("assets").join(&config.asset_root);
    match EarthImageryPackage::load(&root, manifest) {
        Ok(package) => {
            info!(
                target: "terrain_imagery",
                "Earth imagery available: {} tiles, {} regions",
                package.tile_count(),
                package.regions().len()
            );
            let overview_path = format!(
                "{}/{GLOBAL_OVERVIEW_FILE}",
                config.asset_root.trim_end_matches('/')
            );
            imagery.overview = Some(asset_server.load(overview_path.clone()));
            imagery.package = Some(package);
            info!(
                target: "terrain_imagery",
                "Earth global overview bound as fallback albedo: {overview_path}"
            );
        }
        Err(error) => {
            info!(target: "terrain_imagery", "Earth imagery unavailable; using global albedo fallback: {error}");
        }
    }
}

/// Request, poll, and evict imagery for published terrain patches.
pub(crate) fn stream_terrain_imagery(
    config: Res<TerrainImageryConfig>,
    streaming: Res<TerrainStreamingResource>,
    asset_server: Res<AssetServer>,
    mut images: ResMut<Assets<Image>>,
    mut imagery: ResMut<TerrainImageryResource>,
) {
    let Some(package) = imagery.package.as_ref() else {
        return;
    };
    // The global overview is a runtime-loaded image with no mip chain; give it
    // one once it finishes loading so distant patches do not alias.
    if let Some(overview) = imagery.overview.clone() {
        if asset_server.load_state(overview.id()).is_loaded() {
            add_mip_chain_once(&mut images, &overview);
        }
    }
    // Desired imagery is exactly the resolution of the currently published
    // cover, so imagery follows the same visible-first priorities as geometry.
    let mut desired = BTreeSet::new();
    for patch in &streaming.published {
        if let ImageryResolution::Detailed { patch: tile, .. } = package.resolve(patch) {
            desired.insert(tile);
        }
    }

    // Cancel work for patches that are no longer visible.
    imagery.pending.retain(|patch| desired.contains(patch));

    // Admit a bounded number of new uploads per frame, within the imagery
    // budget. Geometry work is never delayed by imagery admission.
    let mut uploads = 0usize;
    for tile in &desired {
        if imagery.handles.contains_key(tile) {
            continue;
        }
        if !within_budget(
            imagery.resident_bytes,
            imagery.pending.len(),
            config.budget_bytes,
        ) || uploads >= config.max_uploads_per_frame
        {
            break;
        }
        let path = imagery_asset_path(&config.asset_root, tile);
        imagery.handles.insert(*tile, asset_server.load(path));
        imagery.pending.insert(*tile);
        uploads += 1;
    }

    // Poll in-flight loads.
    let pending: Vec<TerrainPatch> = imagery.pending.iter().copied().collect();
    for tile in pending {
        let Some(handle) = imagery.handles.get(&tile) else {
            imagery.pending.remove(&tile);
            continue;
        };
        let state = asset_server.load_state(handle.id());
        if state.is_loaded() {
            imagery.pending.remove(&tile);
            if imagery.ready.insert(tile) {
                imagery.resident_bytes += IMAGERY_TILE_BYTES;
                // Colour-match before building mips: the chain must be generated
                // from corrected texels, and the correction is a property of the
                // region this tile belongs to.
                let gain = if config.color_match {
                    imagery
                        .package
                        .as_ref()
                        .map(|package| package.linear_color_gain(&tile))
                        .unwrap_or([1.0; 3])
                } else {
                    [1.0; 3]
                };
                if let Some(handle) = imagery.handles.get(&tile) {
                    apply_color_match_once(&mut images, handle, gain);
                    add_mip_chain_once(&mut images, handle);
                }
            }
        } else if matches!(state, LoadState::Failed(_)) {
            imagery.pending.remove(&tile);
            imagery.handles.remove(&tile);
        }
    }

    // Evict imagery that is no longer visible and release its handle.
    let evict: Vec<TerrainPatch> = imagery
        .handles
        .keys()
        .copied()
        .filter(|patch| !desired.contains(patch))
        .collect();
    for tile in evict {
        imagery.handles.remove(&tile);
        imagery.pending.remove(&tile);
        if imagery.ready.remove(&tile) {
            imagery.resident_bytes = imagery.resident_bytes.saturating_sub(IMAGERY_TILE_BYTES);
        }
        imagery.evictions += 1;
    }
}

/// Upgrade a patch material once its detailed imagery tile is ready. Geometry
/// and collision are untouched; only the albedo source changes.
#[expect(
    clippy::too_many_arguments,
    reason = "The upgrade reads imagery, occlusion, ephemeris, origin, and planet state and must mutate the material asset and patch query."
)]
pub(crate) fn apply_terrain_imagery(
    imagery: Res<TerrainImageryResource>,
    occlusion_config: Res<TerrainOcclusionConfig>,
    ephemeris_snapshot: Option<Res<EphemerisSnapshot>>,
    presentation: Option<Res<PresentationBodyRotation>>,
    render_origin: Res<super::render::RenderOrigin>,
    planet_query: Query<&PlanetComponent>,
    cloud_noise: Res<CloudNoiseBinding>,
    cloud_shadow: Res<CloudShadow>,
    diagnostics: Res<TerrainDiagnosticMode>,
    mut materials: ResMut<Assets<TerrainMaterial>>,
    mut query: Query<(Entity, &mut TerrainPatchRenderState)>,
    mut commands: Commands,
) {
    if imagery.ready.is_empty() {
        return;
    }
    for (entity, mut state) in &mut query {
        let Some(handle) = imagery.imagery_for_patch(state.patch).cloned() else {
            continue;
        };
        let blend = ImageryBlend::for_region(1.0, imagery.region_for_patch(state.patch));
        if state.imagery_blend == blend && state.imagery_albedo == handle {
            continue;
        }
        state.imagery_albedo = handle.clone();
        state.imagery_blend = blend;
        // Rebuild with the current body-fixed frame and precision anchors so the
        // upgraded material matches every other terrain material.
        let orientation = ephemeris_snapshot.as_deref().and_then(|snapshot| {
            planet_query
                .get(state.planet_entity)
                .ok()
                .and_then(|planet| {
                    snapshot.orientation_for_catalog_body(&planet.domain_planet.name)
                })
        });
        let (
            inertial_to_body,
            detail_anchor,
            near_detail_anchor,
            meso_anchor,
            layer_anchor,
            patch_center,
        ) = if let Some(orientation) = orientation {
            let body_to_inertial = presentation
                .as_deref()
                .map(|presentation| presentation.resolve(orientation))
                .unwrap_or_else(|| body_fixed_to_planet_inertial_rotation(orientation));
            (
                Vec4::from_array(body_to_inertial.inverse().as_quat().to_array()),
                body_texture_anchor(
                    render_origin.origin,
                    body_to_inertial,
                    f64::from(state.detail_scale),
                ),
                body_texture_anchor(
                    render_origin.origin,
                    body_to_inertial,
                    f64::from(state.layer.near_detail_scale),
                ),
                body_texture_anchor(
                    render_origin.origin,
                    body_to_inertial,
                    f64::from(super::render::MESO_FREQUENCY),
                ),
                body_texture_anchor(
                    render_origin.origin,
                    body_to_inertial,
                    f64::from(state.layer.tiling_scale),
                ),
                (body_to_inertial * state.mesh_center_body_fixed - render_origin.origin).as_vec3(),
            )
        } else {
            (
                Vec4::W,
                Vec3::ZERO,
                Vec3::ZERO,
                Vec3::ZERO,
                Vec3::ZERO,
                Vec3::ZERO,
            )
        };
        let material = build_terrain_material(
            state.base_material.clone(),
            state.local_albedo.clone(),
            state.local_normal.clone(),
            state.local_detail_weight,
            state.local_albedo_weight,
            state.global_albedo.clone(),
            state.imagery_albedo.clone(),
            state.imagery_blend,
            state.morph_start_m,
            state.morph_end_m,
            patch_center,
            state.detail_texture.clone(),
            state.detail_scale,
            state.occlusion_texture.clone(),
            occlusion_config.self_shadow_strength,
            occlusion_config.sky_occlusion_strength,
            state.layer.albedo_roughness.clone(),
            state.layer.normal.clone(),
            state.layer.weights.clone(),
            state.layer.height.clone(),
            state.layer.blend_weight,
            state.layer.tiling_scale,
            state.layer.patch_uv_scale,
            state.layer.normal_strength,
            state.layer.near_detail_scale,
            state.layer.near_detail_strength,
            detail_anchor,
            near_detail_anchor,
            meso_anchor,
            layer_anchor,
            LAYER_HEIGHT_CONTRAST,
            (-render_origin.origin).as_vec3(),
            inertial_to_body,
            &cloud_noise,
            *cloud_shadow,
            // Keep the patch's diagnostic inputs; only the mode is live state.
            TerrainDiagnosticUniform {
                mode: diagnostics.mode.code(),
                ..state.diagnostic
            },
        );
        let new_handle = materials.add(material);
        // `Assets` does not free an asset merely because its last external
        // handle is dropped; the upgrade path must remove the replaced material
        // explicitly. Dropping only the handle leaked one material per imagery
        // upgrade, so the census grew to several materials per patch and every
        // per-frame material pass wrote all of them.
        let previous = std::mem::replace(&mut state.material_handle, new_handle.clone());
        materials.remove(previous.id());
        commands.entity(entity).insert(MeshMaterial3d(new_handle));
    }
}

/// Admission check: one more tile may be requested only if the resident plus
/// in-flight tiles plus that tile stay within the imagery budget. This prevents
/// unbounded imagery residency without ever needing to evict visible imagery.
fn within_budget(resident_bytes: u64, pending: usize, budget_bytes: u64) -> bool {
    let reserved = resident_bytes + pending as u64 * IMAGERY_TILE_BYTES + IMAGERY_TILE_BYTES;
    reserved <= budget_bytes
}

/// Add a full mip chain to a runtime-loaded image, once. The immutable lookup
/// avoids emitting a modified event for images that already have a chain.
pub(crate) fn add_mip_chain_once(images: &mut Assets<Image>, handle: &Handle<Image>) -> bool {
    let needs_chain = images
        .get(handle.id())
        .is_some_and(|image| image.texture_descriptor.mip_level_count == 1 && image.data.is_some());
    if !needs_chain {
        return false;
    }
    let Some(image) = images.get_mut(handle.id()) else {
        return false;
    };
    let width = image.texture_descriptor.size.width;
    let height = image.texture_descriptor.size.height;
    let Some(data) = image.data.as_ref() else {
        return false;
    };
    if width == 0 || height == 0 {
        return false;
    }
    let filter = if image.texture_descriptor.format.is_srgb() {
        MipFilter::SrgbColor
    } else {
        MipFilter::Color
    };
    let (chain, levels) = mip_chain_rgba8(width, height, data, filter);
    image.data = Some(chain);
    image.texture_descriptor.mip_level_count = levels;
    true
}

/// Encode a linear value as 8-bit sRGB.
fn linear_to_srgb(linear: f32) -> f32 {
    if linear <= 0.003_130_8 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    }
}

/// Decode an 8-bit sRGB value to linear light.
fn srgb_to_linear(encoded: f32) -> f32 {
    if encoded <= 0.040_45 {
        encoded / 12.92
    } else {
        ((encoded + 0.055) / 1.055).powf(2.4)
    }
}

/// Apply a per-channel gain in linear light to an sRGB-encoded RGBA8 buffer.
///
/// Two imagery products with different instruments and atmospheric corrections
/// do not agree in tone, and substituting one for the other at a patch edge
/// turns the region into a pale rectangle. Multiplying the *linear* values is a
/// radiometric correction; multiplying the encoded bytes would instead change
/// contrast and saturation as a side effect.
pub(crate) fn apply_linear_gain_srgb_rgba(data: &mut [u8], gain: [f32; 3]) {
    if gain == [1.0, 1.0, 1.0] {
        return;
    }
    for texel in data.as_chunks_mut::<4>().0 {
        for channel in 0..3 {
            let linear = srgb_to_linear(f32::from(texel[channel]) / 255.0) * gain[channel];
            texel[channel] = (linear_to_srgb(linear.clamp(0.0, 1.0)) * 255.0)
                .round()
                .clamp(0.0, 255.0) as u8;
        }
    }
}

/// Apply a tile's declared colour match once, before its mip chain is built so
/// the chain is generated from corrected texels.
fn apply_color_match_once(
    images: &mut Assets<Image>,
    handle: &Handle<Image>,
    gain: [f32; 3],
) -> bool {
    if gain == [1.0, 1.0, 1.0] {
        return false;
    }
    let Some(image) = images.get_mut(handle.id()) else {
        return false;
    };
    if !matches!(
        image.texture_descriptor.format,
        TextureFormat::Rgba8UnormSrgb | TextureFormat::Rgba8Unorm
    ) {
        return false;
    }
    let Some(data) = image.data.as_mut() else {
        return false;
    };
    apply_linear_gain_srgb_rgba(data, gain);
    true
}

fn imagery_asset_path(asset_root: &str, patch: &TerrainPatch) -> String {
    format!(
        "{asset_root}/tiles/{}/{}/{}_{}.png",
        cube_face_name(patch.face),
        patch.level,
        patch.tile_x,
        patch.tile_y
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::services::cube_sphere::CubeFace;
    use crate::domain::services::imagery_package::{GLOBAL_OVERVIEW_FILE, TILES_DIRECTORY};
    use crate::domain::services::imagery_tiles::ancestor_at_level;
    use crate::domain::services::reference_frames::terrain_lat_lon_to_body_fixed;
    use bevy::math::{DQuat, DVec3};

    #[test]
    fn the_colour_match_switch_only_disables_on_an_explicit_off_value() {
        for off in ["off", " OFF ", "0", "false", "none", "disabled"] {
            assert!(!parse_color_match_switch(off), "{off:?} must disable");
        }
        for on in ["on", "1", "true", "", "typo"] {
            assert!(parse_color_match_switch(on), "{on:?} must keep the match");
        }
        // The default is production behaviour.
        assert!(TerrainImageryConfig::default().color_match);
    }

    #[test]
    fn imagery_residency_budget_accounts_for_the_full_mip_chain() {
        let base = vec![128; 256 * 256 * 4];
        let (chain, _) = mip_chain_rgba8(256, 256, &base, MipFilter::SrgbColor);
        assert_eq!(chain.len() as u64, IMAGERY_TILE_BYTES);
        let budget = TerrainImageryConfig::default().budget_bytes;
        let capacity = budget / IMAGERY_TILE_BYTES;
        assert!(within_budget(
            (capacity - 1) * IMAGERY_TILE_BYTES,
            0,
            budget
        ));
        assert!(!within_budget(capacity * IMAGERY_TILE_BYTES, 0, budget));
    }

    /// A verified temp package with one produced level-12 tile covering the
    /// Papua launch site, plus the level-14 geometry patch it resolves for.
    fn papua_imagery_resource() -> (TerrainImageryResource, TerrainPatch) {
        let root =
            std::env::temp_dir().join(format!("cosmic_imagery_upgrade_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(TILES_DIRECTORY)).unwrap();
        std::fs::write(root.join(GLOBAL_OVERVIEW_FILE), b"").unwrap();

        let mut manifest = EarthImageryManifest::from_ron(EARTH_IMAGERY_MANIFEST).unwrap();
        let digest = "a".repeat(64);
        manifest.global_overview.source_sha256 = digest.clone();
        manifest.global_overview.runtime_sha256 = digest.clone();
        for region in &mut manifest.local_regions {
            region.source_sha256 = digest.clone();
            region.runtime_sha256 = digest.clone();
        }

        let geometry_patch =
            TerrainPatch::for_direction(terrain_lat_lon_to_body_fixed(-8.0, 139.5), 14);
        let tile = ancestor_at_level(&geometry_patch, 12);
        let directory = root
            .join(TILES_DIRECTORY)
            .join(cube_face_name(tile.face))
            .join("12");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join(format!("{}_{}.png", tile.tile_x, tile.tile_y)),
            b"",
        )
        .unwrap();

        let package = EarthImageryPackage::load(&root, manifest).unwrap();
        let mut resource = TerrainImageryResource {
            package: Some(package),
            overview: None,
            handles: HashMap::new(),
            pending: BTreeSet::new(),
            ready: BTreeSet::new(),
            resident_bytes: IMAGERY_TILE_BYTES,
            budget_bytes: 64 * 1024 * 1024,
            evictions: 0,
        };
        let mut images = Assets::<Image>::default();
        let handle = images.add(Image::default());
        resource.handles.insert(tile, handle);
        resource.ready.insert(tile);
        (resource, geometry_patch)
    }

    /// The correction is radiometric: it must scale linear light by the declared
    /// ratio, not scale the encoded bytes (which would change contrast).
    #[test]
    fn color_match_gain_scales_linear_light() {
        let input = [
            [128u8, 64, 200, 255],
            [10, 240, 30, 255],
            [255, 0, 128, 255],
        ];
        let gain = [0.23423_f32, 0.40589, 0.21253];
        let mut data: Vec<u8> = input.iter().flatten().copied().collect();
        apply_linear_gain_srgb_rgba(&mut data, gain);
        for (texel, source) in data.as_chunks::<4>().0.iter().zip(input.iter()) {
            for channel in 0..3 {
                let encoded_in = f32::from(source[channel]) / 255.0;
                let expected_linear = srgb_to_linear(encoded_in) * gain[channel];
                let expected_encoded = linear_to_srgb(expected_linear.clamp(0.0, 1.0));
                let expected = (expected_encoded * 255.0).round().clamp(0.0, 255.0) as u8;
                assert!(
                    texel[channel].abs_diff(expected) <= 1,
                    "channel {channel}: {} != {expected}",
                    texel[channel]
                );
            }
            assert_eq!(texel[3], 255, "alpha must not be touched");
        }
    }

    #[test]
    fn identity_color_match_is_a_no_op() {
        let original: Vec<u8> = (0..32u8).collect();
        let mut data = original.clone();
        apply_linear_gain_srgb_rgba(&mut data, [1.0, 1.0, 1.0]);
        assert_eq!(data, original);
    }

    #[test]
    fn ready_imagery_upgrades_the_material_without_recreating_geometry() {
        let (resource, geometry_patch) = papua_imagery_resource();
        let mut app = App::new();
        app.insert_resource(resource)
            .init_resource::<super::super::render::RenderOrigin>()
            .insert_resource(TerrainOcclusionConfig::default())
            .init_resource::<CloudNoiseBinding>()
            .init_resource::<CloudShadow>()
            .init_resource::<TerrainDiagnosticMode>()
            .insert_resource(Assets::<TerrainMaterial>::default())
            .add_systems(Update, apply_terrain_imagery);

        let entity = app
            .world_mut()
            .spawn(TerrainPatchRenderState {
                patch: geometry_patch,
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
                layer: Default::default(),
                diagnostic: TerrainDiagnosticUniform::default(),
                vegetation_mesh_handle: None,
                water_mesh_handle: None,
                water_material_handle: None,
                river_mesh_handle: None,
                planet_entity: Entity::PLACEHOLDER,
                body_to_inertial_at_spawn: DQuat::IDENTITY,
                render_origin_at_spawn: DVec3::ZERO,
                occlusion_texture: Handle::default(),
                occlusion_owned: false,
                occlusion_field: None,
                baked_sun_body: DVec3::ZERO,
            })
            .id();

        app.update();

        let state = app.world().get::<TerrainPatchRenderState>(entity).unwrap();
        assert_eq!(
            state.imagery_blend.weight, 1.0,
            "detailed imagery must be applied"
        );
        assert!(
            state.imagery_blend.feather_deg > 0.0,
            "a patch inside a region must carry the cross-fade band"
        );
        assert_ne!(
            state.imagery_albedo,
            Handle::default(),
            "the resolved imagery tile must be bound"
        );
        assert_eq!(
            state.mesh_handle,
            Handle::default(),
            "geometry must not be recreated by imagery"
        );
        assert!(
            state.local_surface_handles.is_none(),
            "surface data must not be rebuilt by imagery"
        );
        assert!(
            state.vegetation_mesh_handle.is_none() && state.water_mesh_handle.is_none(),
            "surface and vegetation meshes must not be rebuilt by imagery"
        );
        // The replaced material must be freed, not merely dropped: `Assets`
        // keeps an asset alive until it is explicitly removed, and the old
        // handle-only path leaked one material per imagery upgrade.
        assert_eq!(
            app.world().resource::<Assets<TerrainMaterial>>().len(),
            1,
            "the upgrade must replace, not accumulate, the patch material"
        );
        let upgraded = state.material_handle.clone();
        assert!(
            app.world()
                .resource::<Assets<TerrainMaterial>>()
                .get(&upgraded)
                .is_some(),
            "the upgraded material must exist and be non-blank"
        );

        // A second frame with the same ready imagery must be a no-op.
        app.update();
        let state = app.world().get::<TerrainPatchRenderState>(entity).unwrap();
        assert_eq!(
            state.material_handle, upgraded,
            "already-applied imagery must not rebuild the material"
        );

        // RD-01: 600 stationary frames must not create a single material, mesh
        // or image asset. The imagery path is the one per-frame system that can
        // rebuild a material, and its admission guard is what this counts.
        let materials_before = app.world().resource::<Assets<TerrainMaterial>>().len();
        for _ in 0..600 {
            app.update();
        }
        let materials_after = app.world().resource::<Assets<TerrainMaterial>>().len();
        assert_eq!(
            materials_after,
            materials_before,
            "600 stationary frames created {} material assets",
            materials_after - materials_before
        );
        let state = app.world().get::<TerrainPatchRenderState>(entity).unwrap();
        assert_eq!(
            state.material_handle, upgraded,
            "the material handle must survive 600 no-op frames"
        );

        let _ = std::fs::remove_dir_all(
            std::env::temp_dir().join(format!("cosmic_imagery_upgrade_{}", std::process::id())),
        );
    }

    #[test]
    fn imagery_admission_stays_within_budget() {
        // Empty budget admits nothing.
        assert!(!within_budget(0, 0, IMAGERY_TILE_BYTES - 1));
        // Exactly one tile fits.
        assert!(within_budget(0, 0, IMAGERY_TILE_BYTES));
        // Resident plus in-flight plus the new tile must all fit.
        assert!(!within_budget(
            IMAGERY_TILE_BYTES,
            1,
            2 * IMAGERY_TILE_BYTES
        ));
        assert!(within_budget(IMAGERY_TILE_BYTES, 0, 2 * IMAGERY_TILE_BYTES));
    }

    #[test]
    fn verified_package_overview_is_the_global_fallback() {
        // No package means no override: the catalog albedo stays in use.
        assert!(TerrainImageryResource::default()
            .global_overview()
            .is_none());

        let handle = Handle::<Image>::default();
        let resource = TerrainImageryResource {
            overview: Some(handle.clone()),
            ..TerrainImageryResource::default()
        };
        assert_eq!(resource.global_overview(), Some(&handle));
    }

    #[test]
    fn imagery_asset_path_matches_the_package_layout() {
        let patch = TerrainPatch {
            face: CubeFace::NegX,
            level: 12,
            tile_x: 1672,
            tile_y: 3797,
        };
        assert_eq!(
            imagery_asset_path("large_files/terrain/earth_imagery_v1", &patch),
            "large_files/terrain/earth_imagery_v1/tiles/neg_x/12/1672_3797.png"
        );
    }
}
