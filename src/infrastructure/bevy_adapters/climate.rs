//! Presentation-only measured climatology resource and startup loader.
//!
//! The package is loaded once from the ignored runtime asset tree. It informs
//! sky and cloud presentation only; it is never consulted by flight dynamics,
//! collision, altitude, or the authoritative [`AtmosphereSource`].
//!
//! [`AtmosphereSource`]: crate::domain::services::atmosphere::AtmosphereSource

use crate::domain::services::climate::{
    ClimateLookup, ClimateSample, ClimateSet, DEFAULT_CLIMATE_DIR,
};
use crate::domain::services::shipped_paths;
use bevy::prelude::*;
use std::sync::Arc;

/// Loaded monthly climatology packages, if the optional runtime asset exists.
#[derive(Resource, Debug, Clone, Default)]
pub struct MeasuredClimate(pub Option<Arc<ClimateSet>>);

impl MeasuredClimate {
    pub fn sample(
        &self,
        latitude_deg: f64,
        longitude_deg: f64,
        month_fraction: f64,
    ) -> Option<ClimateSample> {
        self.0
            .as_deref()
            .and_then(|set| set.sample_climate(latitude_deg, longitude_deg, month_fraction))
    }

    pub fn package_count(&self) -> usize {
        self.0.as_deref().map_or(0, ClimateSet::package_count)
    }
}

/// Presentation-only switch for wind-driven motion.
///
/// Foliage sway, cloud advection, cloud shadows and lightning all advance from
/// one presentation clock. On the device the moving cloud shadows read as dark
/// patches crawling over the ground and the swaying canopies as above-ground
/// motion, so the clock is pinned by default and every wind consumer samples
/// the same static field. The phase math and measured wind are still applied,
/// so a future re-enable is one resource flip rather than a shader change.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WindMotion {
    pub animate: bool,
}

/// Presentation wind shared by the cloud deck and the vegetation sway.
///
/// The cloud system resolves one measured sample per frame and writes the
/// direction it actually advects the deck with; vegetation reads this resource
/// so foliage and clouds cannot disagree about which way the wind blows. The
/// deck is advected by the mid-tropospheric wind, so its speed is scaled, while
/// foliage uses the measured surface speed it actually feels. The direction is
/// the quantity that must agree, and it is the same value.
#[derive(Resource, Debug, Clone, Copy)]
pub struct PresentationWind {
    /// Unit horizontal direction in the body-fixed x/z plane (y is zero).
    pub direction_body_fixed: Vec3,
    /// Measured 2 m wind speed in metres per second.
    pub surface_speed_mps: f32,
    /// Whether a measured sample produced the current value. False means the
    /// procedural fallback is in use.
    pub measured: bool,
}

impl Default for PresentationWind {
    fn default() -> Self {
        Self {
            // The documented procedural fallback: a light westerly.
            direction_body_fixed: Vec3::new(0.82, 0.0, 0.57).normalize(),
            surface_speed_mps: 10.0,
            measured: false,
        }
    }
}

/// Load every `.csclim` package in file-name order at rocket-mode startup.
/// Missing or malformed packages leave the procedural presentation untouched.
#[cfg(not(target_arch = "wasm32"))]
pub fn load_default_climate(mut climate: ResMut<MeasuredClimate>) {
    let directory = shipped_paths::resolve(DEFAULT_CLIMATE_DIR);
    let mut paths = match std::fs::read_dir(&directory) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "csclim")
            })
            .collect::<Vec<_>>(),
        Err(error) => {
            info!(
                "measured climate unavailable at {} ({error}); using procedural presentation",
                directory.display()
            );
            return;
        }
    };
    paths.sort();
    let mut packages = Vec::with_capacity(paths.len());
    for path in paths {
        match crate::domain::services::climate::ClimatePackage::from_path(&path) {
            Ok(package) => packages.push(package),
            Err(error) => warn!(
                "climate package {:?} unavailable ({error:?}); skipping",
                path
            ),
        }
    }
    if packages.is_empty() {
        info!("no measured climate packages loaded; using procedural presentation");
        return;
    }
    let count = packages.len();
    climate.0 = Some(Arc::new(ClimateSet::new(packages)));
    info!(
        "measured climate packages loaded: {count} from {}",
        directory.display()
    );
}
