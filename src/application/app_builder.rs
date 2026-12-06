//! Shared application composition for every platform entry point.
//!
//! Desktop (`main.rs`) and Android (`android.rs`) differ only in how launch
//! options arrive and in presentation defaults. The Bevy app itself — plugins,
//! schedule composition, mode selection — is built here so both entries stay
//! identical (AGENTS.md sections 5 and 66).

use bevy::app::{TaskPoolOptions, TaskPoolPlugin, TaskPoolThreadAssignmentPolicy};
#[cfg(target_os = "android")]
use bevy::asset::AssetMetaCheck;
use bevy::asset::AssetPlugin;
#[cfg(target_os = "android")]
use bevy::light::{CascadeShadowConfig, DirectionalLight};
use bevy::log::LogPlugin;
use bevy::prelude::*;
#[cfg(target_os = "android")]
use bevy::window::{MonitorSelection, WindowMode};
#[cfg(not(target_os = "android"))]
use std::num::NonZero;

#[cfg(not(target_os = "android"))]
use crate::application::modes::window_size_from_env;
use crate::application::modes::{LaunchOptions, Mode};
use crate::application::offscreen_capture::{OffscreenCapture, OffscreenCapturePlugin};
use crate::application::plugins::{
    CraftModePlugin, RocketModePlugin, SharedSimulationPlugin, SolarSystemModePlugin,
};
use crate::application::rocket_config::{RocketCatalog, VehicleSelection};
use crate::application::solar_system_startup::SolarCameraEnabled;
use crate::domain::services::gravity::{ForceModelConfig, ForceModelTier};
use crate::infrastructure::bevy_adapters::rocket::gravity_orbit::ActiveForceModel;
use crate::infrastructure::bevy_adapters::rocket::recovery::RecoveryDeckRequest;

/// Reject an unknown requested vehicle before creating the window or renderer.
///
/// Returns the user-facing error instead of exiting: the desktop entry maps it
/// to `exit(2)`, while Android reports it and keeps running.
pub fn validate_vehicle_selection(options: &LaunchOptions) -> Result<(), String> {
    if !matches!(options.mode, Mode::Rocket) {
        return Ok(());
    }
    let selection = VehicleSelection::from(options.vehicle.clone());
    let Some(requested) = selection.requested() else {
        return Ok(());
    };
    let Ok(catalog) = RocketCatalog::from_dir() else {
        // Plugin startup reports catalog load failures.
        return Ok(());
    };
    if catalog.resolve(&selection).is_some() {
        return Ok(());
    }

    let available = catalog.keys().collect::<Vec<_>>().join(", ");
    Err(format!(
        "Unknown vehicle '{}'. Available vehicles: {}",
        requested.as_str(),
        available
    ))
}

pub fn rocket_task_pool_options() -> TaskPoolOptions {
    // Half the logical cores, capped so a big.LITTLE phone still has render,
    // IO and fixed-simulation capacity left. The 0.25 policy measured only two
    // terrain bakes in flight on the 8-core validation device
    // (`terrain: inflight=2 blocked=219` at launch); the ground took tens of
    // seconds to refine and stayed on multi-kilometre patches while the player
    // was already on the pad. Terrain work is the dominant async consumer, so
    // this pool size is the throughput control for streaming. The previous
    // quarter-core policy is retained nowhere else.
    TaskPoolOptions {
        async_compute: TaskPoolThreadAssignmentPolicy {
            min_threads: 2,
            max_threads: 6,
            percent: 0.5,
            on_thread_spawn: None,
            on_thread_destroy: None,
        },
        ..Default::default()
    }
}

/// Asset plugin configuration for the platform.
///
/// Native runs load the repository's checked-in assets from disk. Android has
/// no such directory: the packaged `assets/` tree is served by Android's
/// `AssetManager`, which `bevy_asset` selects automatically for this target.
fn asset_plugin() -> AssetPlugin {
    #[cfg(target_os = "android")]
    {
        AssetPlugin {
            file_path: "assets".to_string(),
            // The APK ships no `.meta` sidecars.
            meta_check: AssetMetaCheck::Never,
            ..default()
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        AssetPlugin {
            file_path: concat!(env!("CARGO_MANIFEST_DIR"), "/assets").to_string(),
            ..default()
        }
    }
}

fn window_plugin(options: &LaunchOptions, offscreen: bool) -> WindowPlugin {
    if offscreen {
        return WindowPlugin {
            primary_window: None,
            exit_condition: bevy::window::ExitCondition::DontExit,
            close_when_requested: false,
            ..default()
        };
    }

    // Bevy's default is hard FIFO vsync, which quantizes any frame that overruns
    // a vblank to the next one and reads as judder. AutoVsync selects relaxed
    // FIFO where the driver supports it, and a short present queue keeps pacing
    // and input latency consistent. `COSMIC_SYSTEMS_PRESENT_MODE=none` disables
    // vsync for profiling only, so measured frame cost is not quantized.
    let present_mode = match std::env::var("COSMIC_SYSTEMS_PRESENT_MODE").as_deref() {
        Ok("none") => bevy::window::PresentMode::AutoNoVsync,
        _ => bevy::window::PresentMode::AutoVsync,
    };

    #[cfg(target_os = "android")]
    {
        WindowPlugin {
            primary_window: Some(Window {
                title: options.mode.title().to_string(),
                // The surface size is owned by the activity; requesting a
                // windowed resolution has no meaning on mobile.
                mode: WindowMode::BorderlessFullscreen(MonitorSelection::Primary),
                present_mode,
                ..default()
            }),
            ..default()
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        WindowPlugin {
            primary_window: Some(Window {
                title: options.mode.title().to_string(),
                resolution: window_size_from_env().unwrap_or((1280, 720)).into(),
                present_mode,
                desired_maximum_frame_latency: NonZero::<u32>::new(2),
                ..default()
            }),
            ..default()
        }
    }
}

/// Compose the simulator for the selected mode.
///
/// The caller owns platform-specific setup (argument parsing, asset staging)
/// and runs the returned app.
pub fn build_app(options: LaunchOptions) -> App {
    let mode = options.mode;
    let vehicle_selection = if matches!(mode, Mode::Rocket) {
        Some(VehicleSelection::from(options.vehicle.clone()))
    } else {
        None
    };
    let launch_site = options.site.unwrap_or_default();
    let recovery_deck = options.recovery_deck;
    let force_model = options.force_model;

    // Offscreen capture renders into an image and writes a PNG, so it needs no
    // presentable swapchain. That is the only way to get a frame on a machine
    // whose Vulkan presentation path is broken while rendering itself works.
    let offscreen = OffscreenCapture::from_env();

    let plugins = DefaultPlugins
        .set(window_plugin(&options, offscreen.is_some()))
        .set(asset_plugin())
        .set(LogPlugin {
            filter: "info,bevy_render::view::window=error,wgpu_hal::vulkan::instance=error"
                .to_string(),
            ..default()
        });
    let plugins = if matches!(mode, Mode::Rocket) {
        plugins.set(TaskPoolPlugin {
            task_pool_options: rocket_task_pool_options(),
        })
    } else {
        plugins
    };

    let plugins = if offscreen.is_some() {
        plugins.disable::<bevy::winit::WinitPlugin>()
    } else {
        plugins
    };

    let mut app = App::new();
    app.add_plugins(plugins);

    #[cfg(target_os = "android")]
    {
        // `WinitSettings::mobile()` is *reactive*: it redraws only on input,
        // which is right for a static menu but freezes a continuously
        // animating simulation. The simulator needs a continuous loop.
        app.insert_resource(bevy::winit::WinitSettings::continuous());
        // Frame rate is limited by AutoVsync present mode (60 FPS on most devices)
        // Loading screen temporarily disabled for diagnostics
        // app.add_plugins(crate::application::loading::AndroidLoadingPlugin);
        app.add_systems(Update, (android_presentation_defaults, android_diagnostics));
        // Install touch camera controls and presentation
        crate::android::presentation::install(&mut app);
        // Rocket flight has no touch camera gesture; its actions come from the
        // on-screen control bar.
        if matches!(mode, Mode::Rocket) {
            crate::android::controls::install(&mut app, mode);
        }
    }

    if let Some(capture) = offscreen {
        app.add_plugins(OffscreenCapturePlugin::runner());
        app.add_plugins(OffscreenCapturePlugin::new(capture));
    }

    match mode {
        Mode::Solar => {
            app.add_plugins((SharedSimulationPlugin, SolarSystemModePlugin));
        }
        Mode::Craft => {
            app.insert_resource(SolarCameraEnabled(false));
            app.add_plugins((
                SharedSimulationPlugin,
                SolarSystemModePlugin,
                CraftModePlugin,
            ));
        }
        Mode::Rocket => {
            app.insert_resource(vehicle_selection.expect("rocket mode has a vehicle selection"));
            app.insert_resource(launch_site);
            if let Some(deck) = recovery_deck {
                app.insert_resource(RecoveryDeckRequest(deck));
            }
            // Earth-bound rocket flight defaults to the degree-two gravity
            // field. The J2 term is the dominant oblateness perturbation for
            // LEO and was previously opt-in, so the default ascent and coast
            // behaved as a spherical Earth. A CLI tier still overrides it.
            let tier = rocket_force_model_tier(force_model);
            app.insert_resource(ActiveForceModel(ForceModelConfig::new(tier)));
            // Rocket mode owns its camera, HUD, and input context.
            app.add_plugins((SharedSimulationPlugin, RocketModePlugin));
        }
    }

    app
}

/// Apply Android-safe presentation settings to newly spawned views.
///
/// MSAA is still disabled: it is the documented driver problem (bevyengine/bevy
/// #8229) and Bevy's own mobile example turns it off. Shadow configuration is
/// deliberately **not** set here. The rocket Sun light declares its own
/// `CascadeShadowConfig` from `ROCKET_SHADOW_*`, and a second generic insert
/// silently overwrote it on Android, so the rocket constants were dead code on
/// the target device. One light, one owner: any future light that needs shadows
/// must declare them where it is spawned.
#[cfg(target_os = "android")]
fn android_presentation_defaults(mut commands: Commands, cameras: Query<Entity, Added<Camera>>) {
    for entity in &cameras {
        commands.entity(entity).insert(Msaa::Off);
    }
}

/// Accumulated on-device diagnostics state (Android only).
#[cfg(target_os = "android")]
#[derive(Default)]
struct AndroidDiagnosticsState {
    elapsed_s: f32,
    frames: u32,
    samples: u32,
    max_delta_s: f32,
    stalls: u32,
    adapter_logged: bool,
    presentation_logged: bool,
}

/// Report the renderer and frame pacing into the startup log so optimisation
/// work can be measured on the device without adb.
#[cfg(target_os = "android")]
fn android_diagnostics(
    time: Res<Time>,
    adapter: Option<Res<bevy::render::renderer::RenderAdapterInfo>>,
    cameras: Query<&Msaa>,
    lights: Query<(&DirectionalLight, Option<&CascadeShadowConfig>)>,
    windows: Query<&Window>,
    performance: Res<
        crate::infrastructure::bevy_adapters::performance_components::PerformanceStats,
    >,
    mut state: Local<AndroidDiagnosticsState>,
) {
    use crate::android::diagnostics;

    if !state.adapter_logged {
        if let Some(adapter) = adapter {
            diagnostics::log(&format!(
                "render: adapter='{}' backend={:?} driver='{}'",
                adapter.0.name, adapter.0.backend, adapter.0.driver
            ));
            state.adapter_logged = true;
        }
    }

    let delta = time.delta_secs();
    state.elapsed_s += delta;
    state.frames += 1;
    state.max_delta_s = state.max_delta_s.max(delta);
    if delta > 0.033 {
        state.stalls += 1;
    }

    if !state.presentation_logged && state.elapsed_s >= 3.0 {
        let camera_count = cameras.iter().count();
        let msaa_off = cameras.iter().filter(|msaa| **msaa == Msaa::Off).count();
        let shadow_casters = lights
            .iter()
            .filter(|(light, _)| light.shadows_enabled)
            .count();
        let cascades = lights
            .iter()
            .filter(|(light, _)| light.shadows_enabled)
            .filter_map(|(_, config)| config.map(|config| config.bounds.len()))
            .max()
            .unwrap_or(0);
        diagnostics::log(&format!(
            "render: cameras={camera_count} msaa_off={msaa_off} shadow_casters={shadow_casters} cascades={cascades}"
        ));
        state.presentation_logged = true;
    }

    if state.elapsed_s >= 5.0 {
        if state.samples < 6 {
            let fps = state.frames as f32 / state.elapsed_s;
            let memory = crate::android::diagnostics::memory_mb().unwrap_or(0);
            let (width, height) = windows
                .single()
                .map(|window| (window.width(), window.height()))
                .unwrap_or((0.0, 0.0));
            // Percentiles separate a steadily slow frame from a few long stalls.
            // Average FPS alone hides the latter, which is what makes the camera
            // and touch feel broken even when the mean looks acceptable.
            let (p95_ms, p99_ms, low_fps) = performance
                .frame_time_summary()
                .map(|summary| {
                    (
                        summary.p95_ms,
                        summary.p99_ms,
                        (1000.0 / summary.p99_ms.max(0.001)).min(999.0),
                    )
                })
                .unwrap_or((0.0, 0.0, 0.0));
            diagnostics::log(&format!(
                "perf: fps={fps:.1} low_fps={low_fps:.1} avg_ms={:.2} p95_ms={p95_ms:.2} p99_ms={p99_ms:.2} max_ms={:.2} stalls={} mem_mb={memory} window={width:.0}x{height:.0}",
                1000.0 / fps.max(0.001),
                state.max_delta_s * 1000.0,
                state.stalls
            ));
        }
        state.samples += 1;
        // After the detailed start-up samples, keep a slow heartbeat. It is the
        // only way to tell "the app is frozen" apart from "the UI stopped
        // reacting" from a log file alone: a heartbeat that stops at a `ui:`
        // line means the process hung, one that continues means it is alive.
        if state.samples >= 6 && state.samples.is_multiple_of(6) {
            let fps = state.frames as f32 / state.elapsed_s;
            let memory = crate::android::diagnostics::memory_mb().unwrap_or(0);
            diagnostics::log(&format!(
                "perf: alive fps={fps:.1} mem_mb={memory} stalls={}",
                state.stalls
            ));
        }
        state.elapsed_s = 0.0;
        state.frames = 0;
        state.max_delta_s = 0.0;
        state.stalls = 0;
    }
}

/// Force-model tier used by rocket flight when the caller does not override
/// it. Earth-bound flight defaults to the degree-two field because J2 is the
/// dominant oblateness perturbation for LEO. The J2 term only applies to
/// Earth, so the same default is harmless for a future non-Earth site.
pub(crate) fn rocket_force_model_tier(override_tier: Option<ForceModelTier>) -> ForceModelTier {
    override_tier.unwrap_or(ForceModelTier::EarthJ2)
}

#[cfg(test)]
mod tests {
    use super::{rocket_force_model_tier, rocket_task_pool_options};
    use crate::domain::services::gravity::ForceModelTier;

    #[test]
    fn rocket_defaults_to_earth_j2_and_honours_an_override() {
        assert_eq!(rocket_force_model_tier(None), ForceModelTier::EarthJ2);
        assert_eq!(
            rocket_force_model_tier(Some(ForceModelTier::TwoBody)),
            ForceModelTier::TwoBody
        );
    }

    #[test]
    fn rocket_mode_reserves_cpu_capacity_for_presentation_during_terrain_bakes() {
        let options = rocket_task_pool_options();
        assert_eq!(options.async_compute.max_threads, 6);
        // Terrain streaming is generation-bound on the validation device: a
        // quarter of eight logical cores admitted only two bakes in flight and
        // left the launch view on coarse patches for tens of seconds. Half the
        // cores is the measured minimum that still leaves the render thread,
        // IO pool and fixed simulation on the other half.
        assert!(options.async_compute.percent >= 0.5);
        assert!(options.async_compute.min_threads >= 2);
    }
}
