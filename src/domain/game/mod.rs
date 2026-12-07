//! Pure MVP game-domain value objects.
//!
//! These types describe player-authored vehicles, missions, and progress. They
//! carry no Bevy state and no simulation behaviour; Bevy adapters and the
//! application layer compile and adapt them into authoritative configuration.

pub mod command_authority;
pub mod flight_bindings;
pub mod mission;
pub mod mission_catalog;
pub mod mission_evaluation;
pub mod mission_run;
pub mod parts;
pub mod profile;
pub mod vehicle_draft;
