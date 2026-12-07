//! Pure MVP mission catalog and progression rules.
//!
//! [`MissionDef`] already carries one data-driven definition. This module owns
//! the ordered set, its validation, and the prerequisite/unlock query. Loading
//! the shipped RON lives in `application::mission_catalog`; no value here
//! carries Bevy state or simulation behaviour.

use super::mission::{MissionDef, MissionDefError, MissionId};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Ordered mission definitions with validated ids and prerequisites.
#[derive(Debug, Clone, PartialEq)]
pub struct MissionCatalog {
    missions: Vec<MissionDef>,
}

impl MissionCatalog {
    /// Validate uniqueness, definitions and the prerequisite chain. A
    /// prerequisite must name an earlier mission so the MVP progression has a
    /// defined order; cycles are therefore impossible.
    pub fn new(missions: Vec<MissionDef>) -> Result<Self, MissionCatalogError> {
        if missions.is_empty() {
            return Err(MissionCatalogError::Empty);
        }
        let mut index_by_id = BTreeMap::new();
        for (index, mission) in missions.iter().enumerate() {
            mission
                .validate()
                .map_err(|error| MissionCatalogError::InvalidMission {
                    mission: mission.id.clone(),
                    error,
                })?;
            if let Some(earlier) = index_by_id.insert(mission.id.clone(), index) {
                return Err(MissionCatalogError::DuplicateId {
                    mission: mission.id.clone(),
                    first_index: earlier,
                    second_index: index,
                });
            }
        }
        for (index, mission) in missions.iter().enumerate() {
            let Some(prerequisite) = &mission.prerequisite else {
                continue;
            };
            let Some(prerequisite_index) = index_by_id.get(prerequisite).copied() else {
                return Err(MissionCatalogError::UnknownPrerequisite {
                    mission: mission.id.clone(),
                    prerequisite: prerequisite.clone(),
                });
            };
            if prerequisite_index >= index {
                return Err(MissionCatalogError::ForwardPrerequisite {
                    mission: mission.id.clone(),
                    prerequisite: prerequisite.clone(),
                });
            }
        }
        Ok(Self { missions })
    }

    pub fn missions(&self) -> &[MissionDef] {
        &self.missions
    }

    pub fn len(&self) -> usize {
        self.missions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.missions.is_empty()
    }

    pub fn get(&self, id: &MissionId) -> Option<&MissionDef> {
        self.missions.iter().find(|mission| &mission.id == id)
    }

    /// A mission is available when it has no prerequisite or the prerequisite
    /// has been completed.
    pub fn is_unlocked(&self, id: &MissionId, completed: &BTreeSet<MissionId>) -> bool {
        self.get(id)
            .is_some_and(|mission| match &mission.prerequisite {
                Some(prerequisite) => completed.contains(prerequisite),
                None => true,
            })
    }

    /// Missions that are currently available, in catalog order.
    pub fn available<'a>(
        &'a self,
        completed: &'a BTreeSet<MissionId>,
    ) -> impl Iterator<Item = &'a MissionDef> + 'a {
        self.missions
            .iter()
            .filter(move |mission| self.is_unlocked(&mission.id, completed))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum MissionCatalogError {
    Empty,
    DuplicateId {
        mission: MissionId,
        first_index: usize,
        second_index: usize,
    },
    InvalidMission {
        mission: MissionId,
        error: MissionDefError,
    },
    UnknownPrerequisite {
        mission: MissionId,
        prerequisite: MissionId,
    },
    ForwardPrerequisite {
        mission: MissionId,
        prerequisite: MissionId,
    },
}

impl fmt::Display for MissionCatalogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "mission catalog must not be empty"),
            Self::DuplicateId {
                mission,
                first_index,
                second_index,
            } => write!(
                f,
                "mission {mission} appears twice (index {first_index} and {second_index})"
            ),
            Self::InvalidMission { mission, error } => {
                write!(f, "invalid mission {mission}: {error}")
            }
            Self::UnknownPrerequisite {
                mission,
                prerequisite,
            } => write!(
                f,
                "mission {mission} requires unknown prerequisite {prerequisite}"
            ),
            Self::ForwardPrerequisite {
                mission,
                prerequisite,
            } => write!(
                f,
                "mission {mission} requires {prerequisite}, which must appear earlier"
            ),
        }
    }
}

impl std::error::Error for MissionCatalogError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::game::mission::{Objective, Reward};

    fn mission(id: &str, prerequisite: Option<&str>) -> MissionDef {
        MissionDef {
            id: MissionId::new(id).unwrap(),
            name: id.to_string(),
            prerequisite: prerequisite.map(|id| MissionId::new(id).unwrap()),
            allowed_parts: Vec::new(),
            objectives: vec![Objective::ReachAltitude {
                min_altitude_m: 100_000.0,
            }],
            reward: Reward {
                unlocked_parts: Vec::new(),
                score: 1,
            },
        }
    }

    #[test]
    fn a_linear_chain_validates_and_unlocks_in_order() {
        let catalog = MissionCatalog::new(vec![
            mission("first", None),
            mission("second", Some("first")),
            mission("third", Some("second")),
        ])
        .expect("valid chain");

        let mut completed = BTreeSet::new();
        assert!(catalog.is_unlocked(&MissionId::new("first").unwrap(), &completed));
        assert!(!catalog.is_unlocked(&MissionId::new("second").unwrap(), &completed));
        completed.insert(MissionId::new("first").unwrap());
        assert!(catalog.is_unlocked(&MissionId::new("second").unwrap(), &completed));
        let available: Vec<_> = catalog
            .available(&completed)
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(available, vec!["first", "second"]);
    }

    #[test]
    fn duplicates_unknown_and_forward_prerequisites_are_rejected() {
        assert!(matches!(
            MissionCatalog::new(vec![mission("same", None), mission("same", None)]),
            Err(MissionCatalogError::DuplicateId { .. })
        ));
        assert!(matches!(
            MissionCatalog::new(vec![mission("first", Some("missing"))]),
            Err(MissionCatalogError::UnknownPrerequisite { .. })
        ));
        assert!(matches!(
            MissionCatalog::new(vec![
                mission("second", Some("first")),
                mission("first", None)
            ]),
            Err(MissionCatalogError::ForwardPrerequisite { .. })
        ));
    }

    #[test]
    fn an_empty_catalog_is_rejected() {
        assert_eq!(
            MissionCatalog::new(Vec::new()),
            Err(MissionCatalogError::Empty)
        );
    }
}
