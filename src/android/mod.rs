//! Android entry point and APK asset staging.
//!
//! Bevy's Android backend requires the application to enter through
//! `#[bevy_main]`, which installs the `AndroidApp` handle before user code runs.
//! APK assets are reachable only through Android's `AssetManager`, but the
//! simulator's data loaders are synchronous filesystem paths. This module
//! bridges the two once at startup by copying the synchronously-read shipped
//! data out of the APK and installing it as the asset root.

pub(crate) mod controls;
pub(crate) mod diagnostics;
pub mod presentation;
pub(crate) mod theme;

use bevy::prelude::bevy_main;
use std::ffi::CString;
use std::fs;
use std::io;
use std::path::Path;

use crate::application::app_builder::{build_app, build_menu_app};
use crate::application::modes::LaunchOptions;
use crate::domain::services::shipped_paths;
use crate::generated_assets::SHIPPED_FILES;

/// Marker written once per build so re-launches skip the copy.
const STAGE_MARKER: &str = "assets/.android-staged";
/// Bumped when the staging algorithm changes, so old markers cannot hide a
/// tree that was staged by a broken version.
const STAGE_SCHEMA: u32 = 2;

#[bevy_main]
pub fn main() {
    diagnostics::install_panic_hook();
    diagnostics::log(&format!(
        "entry: android_main (version {}, git {})",
        env!("CARGO_PKG_VERSION"),
        option_env!("GIT_HASH").unwrap_or("unknown")
    ));

    stage_shipped_assets();
    diagnostics::log("entry: shipped assets staged");

    let mut app = match controls::launch_mode_opt() {
        Some(mode) => {
            diagnostics::log(&format!("entry: mode {mode:?}"));
            let mut options = LaunchOptions::solar();
            options.mode = mode;
            build_app(options)
        }
        None => {
            diagnostics::log("entry: mode Menu");
            build_menu_app()
        }
    };
    // `build_app` already installs the Android presentation systems; installing
    // them here again would run every touch system twice per frame.
    // Disable control panel on Android - use touch camera instead
    // controls::install(&mut app, mode);
    diagnostics::log("entry: app built, entering event loop");
    app.run();
    diagnostics::log("entry: event loop returned");
}

/// Copy the synchronously-read shipped data into internal storage and install it
/// as the asset root. Failures are reported and non-fatal: the simulator then
/// degrades to procedural terrain instead of refusing to start.
fn stage_shipped_assets() {
    let Some(app) = bevy_android::ANDROID_APP.get() else {
        diagnostics::log("staging: Bevy app handle unavailable; assets stay unstaged");
        return;
    };
    let Some(base) = app.internal_data_path() else {
        diagnostics::log("staging: internal data directory unavailable; assets stay unstaged");
        return;
    };

    // The root must be installed even when staging is skipped so every path
    // consumer resolves against the same directory.
    shipped_paths::set_root(&base);

    let marker_version = format!(
        "{}-{}-s{STAGE_SCHEMA}",
        env!("CARGO_PKG_VERSION"),
        option_env!("GIT_HASH").unwrap_or("unknown")
    );
    let marker = base.join(STAGE_MARKER);
    if fs::read_to_string(&marker).is_ok_and(|value| value.trim() == marker_version) {
        diagnostics::log("staging: already staged for this build");
        return;
    }

    let manager = app.asset_manager();
    // Destination tree root: `base/assets`, so staged paths line up with the
    // `assets/...` constants used by the domain and application loaders.
    let destination = base.join("assets");
    let mut copied = 0usize;
    let mut missing = Vec::new();
    let started = std::time::Instant::now();
    diagnostics::log(&format!(
        "staging: copying {} shipped files into {}",
        SHIPPED_FILES.len(),
        destination.display()
    ));
    for (index, path) in SHIPPED_FILES.iter().enumerate() {
        match copy_file(&manager, &destination, path) {
            Ok(true) => copied += 1,
            Ok(false) => missing.push(*path),
            Err(error) => {
                diagnostics::log(&format!("staging: {path}: error {error}"));
                missing.push(*path);
            }
        }
        if index % 25 == 0 {
            // Timestamped because this runs before the window exists: a slow
            // first launch looks like a hang, and only this log can tell.
            diagnostics::log(&format!(
                "staging: {index}/{} files ({:.1}s)",
                SHIPPED_FILES.len(),
                started.elapsed().as_secs_f32()
            ));
        }
    }

    // Only mark a complete copy as staged; a partial copy must be retried on
    // the next launch rather than hidden behind the marker.
    if !missing.is_empty() {
        diagnostics::log(&format!(
            "staging: incomplete: {copied} copied, {} missing (first: {:?})",
            missing.len(),
            missing.first()
        ));
        return;
    }
    if let Some(parent) = marker.parent() {
        if let Err(error) = fs::create_dir_all(parent) {
            diagnostics::log(&format!(
                "staging: cannot create {}: {error}",
                parent.display()
            ));
            return;
        }
    }
    if let Err(error) = fs::write(&marker, marker_version) {
        diagnostics::log(&format!("staging: cannot write marker: {error}"));
    }
    diagnostics::log(&format!(
        "staging: {copied} files staged into {} in {:.1}s",
        base.display(),
        started.elapsed().as_secs_f32()
    ));
}

/// Copy one APK asset to `<destination>/<path>`.
///
/// `Ok(false)` means the APK does not contain the file; `destination` already
/// corresponds to the APK's `assets/` root.
fn copy_file(
    manager: &ndk::asset::AssetManager,
    destination: &Path,
    path: &str,
) -> io::Result<bool> {
    let name = CString::new(path).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("asset path contains a NUL byte: {path}"),
        )
    })?;
    let Some(mut asset) = manager.open(&name) else {
        return Ok(false);
    };
    let bytes = asset.buffer()?;
    let target = destination.join(path);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&target, bytes)?;
    Ok(true)
}

/// Restart the app in `mode` by starting a new activity with the `mode` extra.
///
/// The current activity is finished and the process exits; the new activity
/// reads the extra in `main` and composes that simulation. This is the only
/// supported way to switch modes because plugins cannot be added after `App`
/// has started.
pub fn relaunch_with_mode(mode: &str) {
    use jni::objects::{JObject, JValue};
    use jni::JavaVM;

    let Some(app) = bevy_android::ANDROID_APP.get() else {
        diagnostics::log("menu: no Android app handle; cannot relaunch");
        return;
    };
    // Durable copy of the choice. The activity restart may lose the intent
    // extra when Android restores the task, and `launch_mode_opt` reads this
    // file when no extra is present.
    if let Some(dir) = app.internal_data_path() {
        if let Err(error) = std::fs::write(dir.join("pending_mode"), mode) {
            diagnostics::log(&format!("menu: cannot write pending mode: {error}"));
        }
    }
    let Ok(vm) = (unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }) else {
        diagnostics::log("menu: cannot attach Java VM; cannot relaunch");
        return;
    };
    let Ok(mut env) = vm.attach_current_thread() else {
        diagnostics::log("menu: cannot attach Java thread; cannot relaunch");
        return;
    };
    let activity = unsafe { JObject::from_raw(app.activity_as_ptr().cast()) };
    let package = env
        .call_method(&activity, "getPackageName", "()Ljava/lang/String;", &[])
        .and_then(|value| value.l())
        .ok();
    let manager = env
        .call_method(
            &activity,
            "getPackageManager",
            "()Landroid/content/pm/PackageManager;",
            &[],
        )
        .and_then(|value| value.l())
        .ok();
    let (Some(package), Some(manager)) = (package, manager) else {
        diagnostics::log("menu: cannot resolve package or package manager");
        return;
    };
    let intent = env
        .call_method(
            &manager,
            "getLaunchIntentForPackage",
            "(Ljava/lang/String;)Landroid/content/Intent;",
            &[JValue::Object(&package)],
        )
        .and_then(|value| value.l())
        .ok();
    let Some(intent) = intent else {
        diagnostics::log("menu: no launch intent for the package");
        return;
    };
    if let (Ok(key), Ok(value)) = (env.new_string("mode"), env.new_string(mode)) {
        let _ = env.call_method(
            &intent,
            "putExtra",
            "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;",
            &[JValue::Object(&key), JValue::Object(&value)],
        );
    }
    // Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_CLEAR_TASK.
    let _ = env.call_method(
        &intent,
        "addFlags",
        "(I)Landroid/content/Intent;",
        &[JValue::Int(0x1000_8000)],
    );

    // Schedule the new activity through AlarmManager instead of calling
    // `startActivity` directly. All activities of one package share a process,
    // and the native `android_main` entry does not run again for a recreated
    // activity. The alarm fires after this process exits, so the system starts
    // the activity in a fresh process where `main` reads the mode extra.
    let pending = env
        .call_static_method(
            "android/app/PendingIntent",
            "getActivity",
            "(Landroid/content/Context;ILandroid/content/Intent;I)Landroid/app/PendingIntent;",
            &[
                JValue::Object(&activity),
                JValue::Int(0),
                JValue::Object(&intent),
                // FLAG_CANCEL_CURRENT | FLAG_IMMUTABLE.
                JValue::Int(0x0800_0000 | 0x0400_0000),
            ],
        )
        .and_then(|value| value.l())
        .ok();
    let alarm_service = env.new_string("alarm").ok().and_then(|name| {
        env.call_method(
            &activity,
            "getSystemService",
            "(Ljava/lang/String;)Ljava/lang/Object;",
            &[JValue::Object(&name)],
        )
        .and_then(|value| value.l())
        .ok()
    });
    let now = env
        .call_static_method("java/lang/System", "currentTimeMillis", "()J", &[])
        .and_then(|value| value.j())
        .unwrap_or(0);
    if let (Some(pending), Some(alarm)) = (pending, alarm_service) {
        // AlarmManager.RTC, 400 ms from now.
        let _ = env.call_method(
            &alarm,
            "set",
            "(IJLandroid/app/PendingIntent;)V",
            &[
                JValue::Int(1),
                JValue::Long(now.saturating_add(400)),
                JValue::Object(&pending),
            ],
        );
    } else {
        diagnostics::log("menu: cannot schedule the mode restart");
    }

    let _ = env.call_method(&activity, "finish", "()V", &[]);
    std::process::exit(0);
}
