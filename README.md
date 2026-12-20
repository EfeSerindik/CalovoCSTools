# Calovo CS Tools

Calovo CS Tools is a native Windows desktop application for Steam account management and CS2 utilities. It is built with Rust and WinUI 3 (Microsoft `windows-rs` Reactor) and follows Fluent Design. The interface was migrated from React to native WinUI 3 in v0.2.0; the current release is **v2.8**.

It manages Steam accounts with an **EYA token** (a Steam login credential), so you do not need to type account passwords or handle Steam Guard by hand. Built for the Counter-Strike community by **Yasin Avshar**.

## Features

- **Demo Viewer** – native Rust rewrite of the CS2d viewer: open a CS2 `.dem` file for a fast 2D radar replay with round playback and speed control (1×/2×/4×/8×), round navigation, a scoreboard with K/D/A and live health, a team-colored killfeed with weapons, headshots, assists and flash assists, a round timeline for bomb plants/defuses/detonations, the round win reason, top damage for the round, heatmaps (deaths, presence, utility) and grenade trajectories
- **Steam Login** – one-click login with an EYA token, username/password login with Steam Guard, or license-key (auto) login
- **Steam Account Creation** – email and Steam verification code fields, secure random password generator, random or custom usernames, and a credential vault encrypted with Windows DPAPI
- **Account History** – search, groups, notes, filters (VAC, region, Premier score), batch actions, import from clipboard, white-account import, CSV-style export
- **Cached Accounts** – accounts that logged in without an EYA token, with restore and profile refresh
- **CS2 Loadout** – create and apply loadout presets for T and CT with crisp SVG weapon icons
- **Account Customization** – nickname, real name and bio with character counters, avatar picker with live previews (center-cropped and saved as 512×512 JPEG), optional Steam name-history cleanup, validation before applying, a detailed per-step apply result (profile / avatar upload / alias cleanup) and reusable local profile presets. Settings save automatically and can be applied from the Login page with one click
- **CS2 Settings Cloud Sync** – copy CS2 settings between accounts via Steam Cloud
- **Workshop Cleanup** – clear CS2 Workshop subscriptions
- **CS2 DLL Injection (developer tool)** – validates a `.dll` (PE header, architecture, import table and dependency conflicts) and injects it into `cs2.exe` only, using `LoadLibraryExW` in a remote thread with the DLL's own directory first on the dependency path, plus detailed diagnostics
- **Updates** – separate Updates page with a single Update button, confirmation popup, GitHub release notes, optional mirror proxy, and latency test
- **About** – application information, version, credits, license, and repository links
- **Native WinUI 3 UI** – Mica backdrop, custom title bar, NavigationView, ContentDialogs, Fluent cards, automatic Light / Dark / System theme, and 5 interface languages (English, Turkish, Russian, Simplified Chinese, Traditional Chinese)

## CS2-only DLL Injection

The Injection page is a developer utility that targets **Counter-Strike 2 (`cs2.exe`) exclusively**. When CS2 is not running, the page shows a Counter-Strike 2 emblem with a custom wordmark and a clear "CS2 is not running" message, and lists nothing else; other processes are never offered or accepted as targets.

- Only running `cs2.exe` processes are listed, and `inject_dll` independently rejects any PID whose executable name is not `cs2.exe`.
- The selected DLL is validated before injection: extension, PE headers, DLL flag, supported machine type (x86, x64, ARM64/ARM64EC), architecture match against both CS2 and Calovo, and import dependency conflicts against modules already loaded in CS2.
- The DLL is loaded with `LoadLibraryExW(dll, NULL, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS)` through a small remote-thread stub, so a DLL's sibling dependencies resolve from its own folder instead of CS2's copies. Failures report the real Win32 error with hints for common loader errors.
- **Trusted Mode and anti-cheat:** CS2 runs in Valve's Trusted Mode, which blocks third-party DLLs. Calovo uses only the standard `LoadLibraryExW` remote-thread mechanism and does **not** bypass Trusted Mode, VAC or any other anti-cheat protection (no manual mapping, hollowing, hooking or evasion). Every other Calovo feature works without injecting anything into CS2:
  - **Demo Viewer** parses `.dem` files offline.
  - **CS2 Settings Cloud Sync** uses a dedicated helper process and Steamworks.
  - **Loadout**, **Workshop Cleanup**, **Account Customization** and account management work through Steam's web endpoints and local config files.

Only inject DLLs you trust into CS2 processes you own or are authorized to modify.

## Requirements

- Windows 10 (1809 or newer) or Windows 11
- Windows App Runtime (the version required by `windows-reactor` 0.101, runtime 2.6.4)
- Rust toolchain (stable) with the MSVC toolchain
- Visual Studio Build Tools (C++ build tools and Windows SDK)

## Build

```bash
cargo build --release
```

Output: `target/release/calovo.exe`.

For development:

```bash
cargo check
cargo test
cargo run
```

## Data Folder

Account history, cached data, avatars, the encrypted credential vault, and logs are stored in:

```
%AppData%\Calovo
```

Use **Open Data Folder** on the Settings page to reach it.

## Notes

- Fully close the Steam client before login. If Steam runs as administrator and the app does not, you must close Steam manually.
- The app checks for updates on startup. You can change the update source on the Settings page.

## Project Structure

```
src/
  main.rs            Entry point (GUI and hidden CS2 cloud worker mode)
  lib.rs             Module exports
  winui/             Native WinUI 3 UI (shell, pages, style helpers, demo viewer)
  demo/              CS2 .dem parser (ported from CS2d / source2-demo)
  backend.rs         Shared Tokio runtime, HTTP client, clipboard helpers
  steam_config.rs    Steam config and cached login services
  credentials.rs     Steam credentials and Steam Guard auth
  steam_creator.rs   Account creation helpers and DPAPI vault
  account_history.rs Account history storage and filtering
  cs2.rs             CS2 Premier / GC queries and loadout service
  cs2_cloud.rs       CS2 Steam Cloud sync worker
  profile.rs         Steam profile customization API
  injector.rs        CS2-only PE inspection, dependency checks and DLL injection
  workshop.rs        CS2 Workshop subscription cleanup
  update.rs          GitHub auto-updater
  license.rs         License key account service
  models.rs          Shared data models
  i18n.rs            Localization
  util.rs            Shared utilities
assets/              Icons, language packs, CS2 emblem, weapon SVGs, Steam API DLL, replay test fixture
examples/            Icon generation helper
```

## License

MIT
