<p align="right"><strong>English</strong> | <a href="README.ar.md">العربية</a></p>

# Hush

Windows gaming optimizer written in Rust. It detects running games automatically, lowers the priority of background applications without closing them, switches power plans, monitors hardware temperatures with thermal fail-safe protection, and restores all settings after gameplay ends.

**[Download the latest release](https://github.com/DeloNest/hush/releases/latest)** — Windows 10 and 11, no administrator privileges required. Updates are signed.

## Features

- **Automatic Game Detection:** Discovers Steam, Epic, GOG, Xbox, EA, Ubisoft, Battle.net, Riot, and custom game directories. Enters Game Mode automatically and reverts changes upon exit.
- **Safe Background Easing:** Applies Below Normal CPU, EcoQoS, Low Memory, and Low I/O priority strictly to allowlisted background apps. Never touches games with anti-cheat, launchers, Discord, OBS, Windows system processes, or Hisn.
- **Session Safety and Thermal Watchdog:** Journals every modification before applying it, runs a standalone `--boost-watchdog` process for crash recovery, warns at 83°C GPU, auto-reverts at 85°C GPU / 90°C CPU or sensor loss, and provides a one-click **Reset Everything** option.
- **Per-Game Profiles, Telemetry, and Tuning:** Live CPU, GPU, VRAM, RAM, Disk, and Fan readings (NVML, PDH, and optional PawnIO), non-injecting PresentMon FPS and 1% Low benchmarking, MSI Afterburner / factory-bounded NVML GPU profiles, FanControl integration, A/B testing, Settings Advisor (FSR/NIS), PC diagnostics, reversible system tweaks, and safe disk cleanup.

## Data Directories

| Folder | Purpose |
|---|---|
| `%LOCALAPPDATA%\Hush` | Settings, games list, per-game profiles, session journal, tweaks backup, cleanup log, tools |

On first launch, Hush copies (without deleting) existing game settings, `clean.json`, and `tools\` from `%LOCALAPPDATA%\HisnHush` if present, and recovers any unfinished session journal.

## Build

```powershell
cargo test --workspace
.\release.ps1 0.5.0 "Release notes"   # Build, sign, and publish
cargo run -p hush-app
```

## Credits

[Fluent UI System Icons](https://github.com/microsoft/fluentui-system-icons) © Microsoft, MIT License.

## License

All rights reserved. See [LICENSE](LICENSE).
