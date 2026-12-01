# Cosmic Systems

A solar-system and spaceflight simulator in Rust and Bevy. One shared simulation
drives three modes:

| Mode | Command | Scope |
| --- | --- | --- |
| Solar | `cargo run` | DE440 ephemerides, orbits, body inspection |
| Craft | `cargo run -- craft` | the UFO/craft in the same solar system |
| Rocket | `cargo run -- rocket` | 6-DOF launch, ascent, staging, entry, landing |

Celestial state comes from DE440 kernels. Terrain, atmosphere, clouds, water and
vehicle dynamics are modelled in `src/domain` and rendered through Bevy adapters
in `src/infrastructure`.

Status, verified work, and open defects: [`docs/progress/`](docs/progress/README.md).

## Build and run

Requires a current stable Rust toolchain and a desktop Linux environment with a
working Vulkan driver. The large kernel and terrain payloads are not committed:
provision the kernels first, then ingest only the datasets you need.

```bash
scripts/provision_de440_kernels.sh
cargo run
cargo run -- craft
cargo run -- rocket
```

Rocket-mode options:

```bash
cargo run -- rocket --vehicle falcon9 --site ksc
cargo run -- rocket --site ksc --force-model earth-harmonics
```

- `--vehicle`: `falcon9`, `starship`, `sls`, `electron`.
- `--site`: `papua`, `ksc` (alias `lc39a`), `starbase`, `vandenberg`, `wallops`,
  `kourou`, `baikonur`, `mahia`; `ksc-reference` is the legacy physics-baseline
  point.
- `--force-model`: `planet-sun` (default), `two-body`, `earth-j2`,
  `earth-harmonics`, `earth-moon-sun`.
- `--recovery-deck <lat>,<lon>`: sea-surface recovery deck in terrain-radial
  degrees.

Unknown options fail before a window opens.

## Android

Android builds run from Termux with the SDK and NDK; there is no Android Studio
project to import.

```bash
. scripts/android_env.sh
bash scripts/build_android_apk.sh
# android/app/build/outputs/apk/debug/app-debug.apk
```

Select a mode with the launcher intent extra `--es mode rocket`. Without adb,
diagnostics go to
`/sdcard/Android/media/com.rendivs925.cosmicsystems/cosmic_startup.log`.
Toolchain, touch handling and the log line reference:
[`docs/android.md`](docs/android.md).

## Web

```bash
make build-wasm
trunk serve
```

## Validation

The CI workflow runs:

```bash
cargo fmt --check
cargo check --features dem
cargo clippy --features dem -- -D warnings
cargo test --features dem
```

Run all three modes for startup or mode changes. Tests that read
`assets/large_files/terrain/` fail when the payload is absent; that is a missing
dataset, not a code regression.

## Documentation

- [`docs/`](docs/README.md): architecture, datasets, measurement, historical
  reports.
- [`openspec/`](openspec/specs): requirements and active changes.
- [`AGENTS.md`](AGENTS.md): architecture, precision, determinism and platform
  constraints for contributors.
- [`.opencode/skills/`](.opencode/skills): task-specific playbooks.

## License

MIT. See [LICENSE](LICENSE).
