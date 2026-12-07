//! RON-backed MVP mission-catalog loading.
//!
//! The domain owns [`MissionCatalog`](crate::domain::game::mission_catalog::MissionCatalog)
//! and its progression rules; this module owns the file schema location and
//! fail-fast loading, mirroring `part_catalog` and `rocket_config`.

use crate::domain::game::mission::MissionDef;
use crate::domain::game::mission_catalog::{MissionCatalog, MissionCatalogError};
use ron::error::SpannedError;
use ron::extensions::Extensions;
use ron::Options;
use std::fmt;
use std::fs;
use std::path::PathBuf;

/// Location of the shipped mission catalog, relative to the asset root.
pub const MISSIONS_RELATIVE_PATH: &str = "assets/configs/missions";
/// Default MVP mission-catalog file stem.
pub const DEFAULT_MISSION_CATALOG_FILE: &str = "mvp_missions.ron";

/// Loads the shipped MVP mission catalog, failing fast on missing or invalid
/// data.
pub fn load_default_mission_catalog() -> Result<MissionCatalog, MissionCatalogLoadError> {
    let path = missions_root().join(DEFAULT_MISSION_CATALOG_FILE);
    let text = fs::read_to_string(&path).map_err(|source| MissionCatalogLoadError::Io {
        path: path.clone(),
        source,
    })?;
    let missions: Vec<MissionDef> = Options::default()
        .with_default_extension(Extensions::IMPLICIT_SOME)
        .from_str(&text)
        .map_err(MissionCatalogLoadError::Parse)?;
    MissionCatalog::new(missions).map_err(MissionCatalogLoadError::Invalid)
}

fn missions_root() -> PathBuf {
    crate::domain::services::shipped_paths::resolve(MISSIONS_RELATIVE_PATH)
}

#[derive(Debug)]
pub enum MissionCatalogLoadError {
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Parse(SpannedError),
    Invalid(MissionCatalogError),
}

impl fmt::Display for MissionCatalogLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "cannot read {}: {source}", path.display()),
            Self::Parse(error) => write!(f, "mission catalog RON parse error: {error}"),
            Self::Invalid(error) => write!(f, "invalid mission catalog: {error}"),
        }
    }
}

impl std::error::Error for MissionCatalogLoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Parse(error) => Some(error),
            Self::Invalid(error) => Some(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::part_catalog::load_default_part_catalog;
    use crate::domain::game::mission::MissionId;
    use std::collections::BTreeSet;

    #[test]
    fn shipped_mission_catalog_loads_and_orders_the_earth_chain() {
        let catalog = load_default_mission_catalog().expect("shipped missions must load");
        let ids: Vec<_> = catalog.missions().iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "reach_space",
                "achieve_orbit",
                "deploy_satellite",
                "recover_capsule"
            ]
        );

        let mut completed = BTreeSet::new();
        assert!(catalog.is_unlocked(&MissionId::new("reach_space").unwrap(), &completed));
        for locked in ["achieve_orbit", "deploy_satellite", "recover_capsule"] {
            assert!(!catalog.is_unlocked(&MissionId::new(locked).unwrap(), &completed));
        }
        completed.insert(MissionId::new("reach_space").unwrap());
        assert!(catalog.is_unlocked(&MissionId::new("achieve_orbit").unwrap(), &completed));
    }

    #[test]
    fn every_mission_part_exists_and_rewards_unlock_the_next_mission_parts() {
        let parts = load_default_part_catalog().expect("shipped parts must load");
        let catalog = load_default_mission_catalog().expect("shipped missions must load");
        let known: BTreeSet<_> = parts.iter().map(|part| part.id.clone()).collect();

        for (index, mission) in catalog.missions().iter().enumerate() {
            for part in &mission.allowed_parts {
                assert!(
                    known.contains(part),
                    "{} allows unknown part {}",
                    mission.id,
                    part.as_str()
                );
            }
            for part in &mission.reward.unlocked_parts {
                assert!(
                    known.contains(part),
                    "{} rewards unknown part {}",
                    mission.id,
                    part.as_str()
                );
                let next = catalog.missions().get(index + 1);
                assert!(
                    next.is_some_and(|next| next.allowed_parts.contains(part)),
                    "{} rewards {} but the next mission does not allow it",
                    mission.id,
                    part.as_str()
                );
            }
        }
    }

    #[test]
    fn objectives_match_the_four_earth_milestones() {
        let catalog = load_default_mission_catalog().expect("shipped missions must load");
        for mission in catalog.missions() {
            assert_eq!(
                mission.objectives.len(),
                if mission.id.as_str() == "deploy_satellite" {
                    2
                } else {
                    1
                }
            );
        }
        assert_eq!(catalog.len(), 4);
    }
}
