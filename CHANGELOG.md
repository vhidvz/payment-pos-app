# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [1.3.1] - 2026-12-02

### Fixed

- The AppImage bundles only a verified AppRun: v1.3.0's was a CDN error page, so the app would not start. @vhidvz
- `check-appimage` fails the release run when the AppImage's entry program is not an ELF binary. @vhidvz
- The release build retries when a tool download fails, as the Windows NSIS download did for v1.3.0. @vhidvz

## [1.3.0] - 2026-12-01

### Added

- Several card readers at once, each under a name (`/api/v1/providers/{name}/…`), two SSP1126s included. @vhidvz
- `POST /api/v1/providers` adds a reader and `DELETE` removes one — never the active one, never mid-sale. @vhidvz
- Providers → *Add a reader* in the console; the guide explains two readers on one PC. @vhidvz
- `posture.instanceDigests`: each reader's own fingerprint; a second real reader's receipts are signed under its name. @vhidvz
- A kind's name is only ever a reader of that kind, and two readers never point at one terminal. @vhidvz
- `GET /api/v1/system` lists `readerKinds`, so the console can add any kind whatever readers exist. @vhidvz

### Changed

- Settings keep readers as `providers.instances`; a 1.2 file or body becomes one reader per kind, named after it. @vhidvz
- The device fingerprint stays the active reader's, exactly as in 1.2, so upgrading or adding a reader revokes no trust. @vhidvz
- The settings file keeps 1.2's `providers.configs` beside the readers, so a rollback to 1.2 still finds its terminal. @vhidvz
- A refused or unsaved settings write leaves every live reader as it was; one without the readers keeps them. @vhidvz
- `postureChanged` on a receipt reflects only the lock and that reader, not the shop's other readers. @vhidvz

## [1.2.1] - 2026-11-06

### Fixed

- `posd` always answers the console's own origins, so a narrowed corsAllowedOrigins no longer shows "API offline". @vhidvz

## [1.2.0] - 2026-10-19

### Changed

- Only `posd` serves the API; the console binds no port and installs, starts and restarts posd as a user service. @vhidvz
- An AppImage installs itself on first run; "Start at boot" became "Open in the tray at login" (the API runs regardless). @vhidvz
- Updates restart the background API on the new version instead of refusing while posd runs (`posdRunning` is gone). @vhidvz
- `--install` sets up the service, `--uninstall` removes it; a rollback to before 1.2 removes it too. @vhidvz
- posd publishes where it serves (`serving.json`): after a failed port change the console still reaches it. @vhidvz

### Fixed

- posd finishes the payment in flight on SIGTERM (300 s cap) instead of dropping it; `/api/v1/health` names the process. @vhidvz
- A proxy set for posd survives a console started without it; a stranger on the port no longer causes respawns. @vhidvz
- Auto-install runs only in the copy that keeps running; a second Ctrl-C stops posd without waiting. @vhidvz
- The detached posd log is appended (reset past 1 MiB) and removed on uninstall; `--install-status` shows the mode in use. @vhidvz

## [1.1.1] - 2026-10-17

### Fixed

- Guide: the posd systemd box is now a command that writes the unit; `enable` no longer fails "does not exist". @vhidvz

## [1.1.0] - 2026-10-16

### Added

- Security screen: set the lock and auto-lock, manage webhooks, turn receipts on — via the system's admin prompt. @vhidvz
- In-app Guide covering every feature, and a self-ticking getting-started checklist on the Overview. @vhidvz
- Signed-receipt panel on results; Operations says whether the selected terminal's receipts are signed. @vhidvz
- Settings explains each data file and can roll back to the previous AppImage version. @vhidvz
- `posd admin --json`, `set-password --stdin` and `events enable|disable <id>`. @vhidvz
- `GET /api/v1/events` adds `eventTypes` and `adminFile` (path, world-readable). @vhidvz

### Fixed

- Blank window on hosts with a new Mesa: the AppImage no longer bundles libwayland; CI checks it. @vhidvz

## [1.0.0] - 2026-10-14

### Added

- initial release 🎉​🎊​.

[unreleased]: https://github.com/vhidvz/payment-pos-app/compare/v1.3.1...HEAD
[1.3.1]: https://github.com/vhidvz/payment-pos-app/compare/v1.3.0...v1.3.1
[1.3.0]: https://github.com/vhidvz/payment-pos-app/compare/v1.2.1...v1.3.0
[1.2.1]: https://github.com/vhidvz/payment-pos-app/compare/v1.2.0...v1.2.1
[1.2.0]: https://github.com/vhidvz/payment-pos-app/compare/v1.1.1...v1.2.0
[1.1.1]: https://github.com/vhidvz/payment-pos-app/compare/v1.1.0...v1.1.1
[1.1.0]: https://github.com/vhidvz/payment-pos-app/compare/v1.0.0...v1.1.0
[1.0.0]: https://github.com/vhidvz/payment-pos-app/releases/tag/v1.0.0
