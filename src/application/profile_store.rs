//! Versioned player-profile persistence.
//!
//! The domain profile owns the schema, validation and defaults. This adapter
//! only moves bytes: it encodes RON, writes a temporary file and renames it into
//! place, keeps the previous good file as `.ron.bak`, and recovers from that
//! backup when the main file cannot be decoded.
//!
//! A read never deletes or rewrites the main file. Recovery reports that it
//! used the backup so the caller can decide what to keep; a corrupt file stays
//! available for diagnosis instead of being silently replaced.

use crate::domain::game::profile::{PlayerProfile, PlayerProfileError};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

/// Canonical file name inside the caller's profile directory.
pub const PROFILE_FILE_NAME: &str = "profile.ron";

/// Failure to encode, write, read or validate a profile.
#[derive(Debug)]
pub enum ProfileStoreError {
    Io(std::io::Error),
    Encode(ron::Error),
    Decode(ron::error::SpannedError),
    Invalid(PlayerProfileError),
}

impl fmt::Display for ProfileStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "profile I/O failed: {error}"),
            Self::Encode(error) => write!(f, "profile encoding failed: {error}"),
            Self::Decode(error) => write!(f, "profile is not valid RON: {error}"),
            Self::Invalid(error) => write!(f, "profile failed validation: {error}"),
        }
    }
}

impl std::error::Error for ProfileStoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Encode(error) => Some(error),
            Self::Decode(error) => Some(error),
            Self::Invalid(error) => Some(error),
        }
    }
}

/// One-generation backup next to `path`.
pub fn backup_path(path: &Path) -> PathBuf {
    path.with_extension("ron.bak")
}

/// Result of a load that may have fallen back to the backup.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedProfile {
    pub profile: PlayerProfile,
    pub recovered_from_backup: bool,
}

/// Validate and serialize a profile to RON.
pub fn encode(profile: &PlayerProfile) -> Result<String, ProfileStoreError> {
    profile.validate().map_err(ProfileStoreError::Invalid)?;
    ron::ser::to_string_pretty(profile, ron::ser::PrettyConfig::default())
        .map_err(ProfileStoreError::Encode)
}

/// Decode and validate a profile from RON.
pub fn decode(text: &str) -> Result<PlayerProfile, ProfileStoreError> {
    let profile: PlayerProfile = ron::from_str(text).map_err(ProfileStoreError::Decode)?;
    profile.validate().map_err(ProfileStoreError::Invalid)?;
    Ok(profile)
}

/// Read and decode one profile file.
pub fn load(path: &Path) -> Result<PlayerProfile, ProfileStoreError> {
    let text = fs::read_to_string(path).map_err(ProfileStoreError::Io)?;
    decode(&text)
}

/// Encode, write a temporary file, back up the previous file, then rename into
/// place.
///
/// The rename is atomic on the same filesystem, so a crash leaves either the
/// old file or the new one, never a truncated profile. The backup is written
/// only when a main file already exists.
pub fn save(path: &Path, profile: &PlayerProfile) -> Result<(), ProfileStoreError> {
    let text = encode(profile)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(ProfileStoreError::Io)?;
    }
    let temporary = path.with_extension("ron.tmp");
    fs::write(&temporary, text.as_bytes()).map_err(ProfileStoreError::Io)?;
    if path.exists() {
        fs::copy(path, backup_path(path)).map_err(ProfileStoreError::Io)?;
    }
    fs::rename(&temporary, path).map_err(ProfileStoreError::Io)?;
    Ok(())
}

/// Load a profile, recovering from the backup when the main file is missing or
/// invalid.
///
/// A completely absent profile (neither file exists) yields the domain default.
/// If both files exist and neither decodes, the primary error is returned; the
/// caller keeps the default rather than guessing.
pub fn load_or_default(path: &Path) -> Result<LoadedProfile, ProfileStoreError> {
    let backup = backup_path(path);
    if !path.exists() && !backup.exists() {
        return Ok(LoadedProfile {
            profile: PlayerProfile::default(),
            recovered_from_backup: false,
        });
    }
    match load(path) {
        Ok(profile) => Ok(LoadedProfile {
            profile,
            recovered_from_backup: false,
        }),
        Err(primary_error) => {
            if backup.exists() {
                if let Ok(profile) = load(&backup) {
                    return Ok(LoadedProfile {
                        profile,
                        recovered_from_backup: true,
                    });
                }
            }
            Err(primary_error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

    fn test_dir(label: &str) -> PathBuf {
        let serial = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "cosmic_systems_profile_{}_{label}_{serial}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("test profile directory");
        dir
    }

    fn profile_with_volume(master_volume: f32) -> PlayerProfile {
        let mut profile = PlayerProfile::default();
        profile.settings.master_volume = master_volume;
        profile
    }

    #[test]
    fn save_then_load_round_trips_the_profile() {
        let dir = test_dir("round_trip");
        let path = dir.join(PROFILE_FILE_NAME);
        let profile = profile_with_volume(0.4);

        save(&path, &profile).expect("profile saves");
        let loaded = load_or_default(&path).expect("profile loads");

        assert_eq!(loaded.profile, profile);
        assert!(!loaded.recovered_from_backup);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn second_save_keeps_the_previous_file_as_a_backup() {
        let dir = test_dir("backup");
        let path = dir.join(PROFILE_FILE_NAME);
        let first = profile_with_volume(0.3);
        let second = profile_with_volume(0.6);

        save(&path, &first).expect("first save");
        save(&path, &second).expect("second save");

        assert_eq!(load(&path).expect("current profile"), second);
        assert_eq!(load(&backup_path(&path)).expect("backup profile"), first);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_main_file_recovers_from_the_backup() {
        let dir = test_dir("corrupt");
        let path = dir.join(PROFILE_FILE_NAME);
        let profile = profile_with_volume(0.5);

        save(&path, &profile).expect("seed save");
        fs::copy(&path, backup_path(&path)).expect("seed backup");
        fs::write(&path, b"this is not a profile").expect("corrupt main");

        let loaded = load_or_default(&path).expect("backup recovers");
        assert_eq!(loaded.profile, profile);
        assert!(loaded.recovered_from_backup);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_profile_uses_the_domain_default() {
        let dir = test_dir("missing");
        let path = dir.join(PROFILE_FILE_NAME);

        let loaded = load_or_default(&path).expect("absent profile defaults");
        assert_eq!(loaded.profile, PlayerProfile::default());
        assert!(!loaded.recovered_from_backup);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_profile_is_rejected_before_writing() {
        let profile = profile_with_volume(2.0);
        assert!(matches!(
            encode(&profile),
            Err(ProfileStoreError::Invalid(_))
        ));
    }
}
