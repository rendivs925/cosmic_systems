//! Restart the application in a selected mode.
//!
//! The menu is a separate startup composition, so switching modes restarts the
//! process instead of trying to add or remove simulation plugins at runtime.

/// Restart in `mode` (`"solar"`, `"craft"` or `"rocket"`).
///
/// On Android this starts a new activity with the `mode` intent extra and
/// finishes the menu activity. On desktop it re-executes the binary with the
/// mode argument.
#[cfg(target_os = "android")]
pub fn relaunch_with_mode(mode: &str) {
    crate::android::relaunch_with_mode(mode);
}

#[cfg(not(target_os = "android"))]
pub fn relaunch_with_mode(mode: &str) {
    if let Ok(executable) = std::env::current_exe() {
        let _ = std::process::Command::new(executable).arg(mode).spawn();
    }
    std::process::exit(0);
}
