# Hush

Windows gaming optimizer: detects your games automatically, eases background apps without closing them, switches power plans, monitors hardware telemetry with thermal fail-safe protection, and restores everything cleanly after you play.

**[Download the latest version](https://github.com/DeloNest/hush/releases/latest)**: Windows 10 and 11, no administrator rights needed. Updates are signed.

## Features
- **Game Detection:** Discovers Steam, Epic, GOG, Xbox, EA, Ubisoft, Battle.net, Riot, and custom game folders; automatically enters Game Mode and reverts after exit.
- **Safe Background Easing:** Applies Below Normal CPU, EcoQoS, Low Memory, and Low I/O priority to allowlisted background apps only. Never touches games with anti-cheat, launchers, Discord, OBS, Windows, or Hisn.
- **Session Safety & Thermal Watchdog:** Journals every change before applying, runs a standalone `--boost-watchdog` process for crash recovery, warns at 83°C GPU, auto-reverts at 85°C GPU / 90°C CPU or sensor loss, and offers one-click **Reset Everything**.
- **Per-Game Profiles, Telemetry & Tuning:** Live CPU/GPU/VRAM/RAM/Disk/Fan readings (NVML + PDH + optional PawnIO), non-injecting PresentMon FPS / 1% Low benchmarking, MSI Afterburner / factory-bounded NVML GPU profiles, FanControl integration, A/B Lab, Settings Advisor (FSR/NIS), PC check, lasting tweaks with restore, and safe disk cleanup.

## Data
| Folder | Purpose |
|---|---|
| `%LOCALAPPDATA%\Hush` | Settings, games list, per-game profiles, session journal, tweaks backup, cleanup log, tools |

On first run, Hush copies (without deleting) game settings, `clean.json`, and `tools\` from `%LOCALAPPDATA%\HisnHush` if present, and recovers any unfinished journal.

## Build
```powershell
cargo test --workspace
.\release.ps1 0.5.0 "Release notes"   # build, sign and publish
cargo run -p hush-app
```

## Credits
[Fluent UI System Icons](https://github.com/microsoft/fluentui-system-icons) © Microsoft, MIT License.
