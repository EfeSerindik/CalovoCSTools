# Calovo CS Tools

Calovo CS Tools is a native Windows desktop application for Steam account management and CS2 utilities. It is built with Rust and WinUI 3 (Microsoft `windows-rs` Reactor) and follows Fluent Design. The interface was migrated from React to native WinUI 3 in v0.2.0.

It manages Steam accounts with an **EYA token** (a Steam login credential), so you do not need to type account passwords or handle Steam Guard by hand. Built for the Counter-Strike community by **Yasin Avshar** and **Efe Schidick**.

## Features

- **Steam Login** – one-click login with an EYA token, username/password login with Steam Guard, or license-key (auto) login
- **Steam Account Creation** – email and Steam verification code fields, secure random password generator, random or custom usernames, and a credential vault encrypted with Windows DPAPI
- **Account History** – search, groups, notes, filters (VAC, region, Premier score), batch actions, import from clipboard, white-account import, CSV-style export
- **Cached Accounts** – accounts that logged in without an EYA token, with restore and profile refresh
- **CS2 Loadout** – create and apply loadout presets for T and CT with crisp SVG weapon icons
- **Profile Personalization** – nickname, real name, bio, and avatar (saved as a 512×512 JPEG)
- **CS2 Settings Cloud Sync** – copy CS2 settings between accounts via Steam Cloud
- **Workshop Cleanup** – clear CS2 Workshop subscriptions
- **VACnet Diagnostics** – honest, read-only connection diagnostics (Steam / CS2 install, `-insecure` launch options, network reachability, clock check, tracked account VAC flags) and official troubleshooting links
- **Auto Update** – GitHub release check with optional mirror proxy and latency test
- **Native WinUI 3 UI** – Mica backdrop, custom title bar, NavigationView, ContentDialogs, Fluent cards, automatic Light / Dark / System theme, and 5 interface languages (English, Turkish, Russian, Simplified Chinese, Traditional Chinese)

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

## Security and Compliance

- Created account passwords and verification codes are encrypted at rest with Windows DPAPI (per-user scope).
- Calovo never bypasses Steam CAPTCHA, email verification, VAC, or any anti-cheat system.
- VACnet is Valve's server-side system. Calovo does not include any bypass, cheat, or kernel-level workaround. The VACnet page only runs local/network diagnostics and links to official Valve, FACEIT, and xplay resources.

## Notes

- Fully close the Steam client before login. If Steam runs as administrator and the app does not, you must close Steam manually.
- The app checks for updates on startup. You can change the update source on the Settings page.

## Project Structure

```
src/
  main.rs            Entry point (GUI and hidden CS2 cloud worker mode)
  lib.rs             Module exports
  winui/             Native WinUI 3 UI (shell, pages, style helpers)
  backend.rs         Shared Tokio runtime, HTTP client, clipboard helpers
  steam_config.rs    Steam config and cached login services
  credentials.rs     Steam credentials and Steam Guard auth
  steam_creator.rs   Account creation helpers and DPAPI vault
  account_history.rs Account history storage and filtering
  cs2.rs             CS2 Premier / GC queries and loadout service
  cs2_cloud.rs       CS2 Steam Cloud sync worker
  profile.rs         Steam profile personalization
  vacnet.rs          Read-only VACnet diagnostics
  workshop.rs        CS2 Workshop subscription cleanup
  update.rs          GitHub auto-updater
  license.rs         License key account service
  models.rs          Shared data models
  i18n.rs            Localization
  util.rs            Shared utilities
assets/              Icons, language packs, weapon SVGs, Steam API DLL
examples/            Icon generation helper
```

## License

MIT
