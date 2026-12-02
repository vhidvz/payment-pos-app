# Ledger POS

Turns a payment terminal into a **local REST API**. Your till, web shop or script
asks for a payment, the customer taps their card, you get the receipt back as
JSON. The API is served by `posd`, a background service that starts at login and
keeps running with or without a window; the desktop console that comes with it is
for setup and monitoring, and installs and looks after `posd` by itself.

Drives the **Saman SSP1126**. A built-in **sandbox** terminal simulates the same
operations so you can build your integration without hardware.

![The Ledger POS console](screenshot.png)

Everything below is also in the app itself: **Guide** in the sidebar explains every feature with
this machine's real addresses, and the **Overview** keeps a getting-started checklist that ticks
itself as you go.

## Install

**Download** the file for your system from the
[GitHub releases](https://github.com/vhidvz/payment-pos-app/releases) — or build it yourself (below).
Linux needs WebKitGTK 4.1: Ubuntu 22.04, Debian 12, Fedora 36 or newer, and any current Arch or
Manjaro.

### 1. Prerequisites

Everywhere: **Node 22**, **pnpm 10** (`corepack enable pnpm`) and **Rust**
([rustup.rs](https://rustup.rs)). Then, per system — the full list is in the
[Tauri prerequisites](https://v2.tauri.app/start/prerequisites/):

```sh
# Arch / Manjaro
sudo pacman -S --needed base-devel openssl webkit2gtk-4.1 gtk3 libsoup3 \
                        librsvg libappindicator-gtk3

# Debian / Ubuntu
sudo apt install build-essential curl wget file libssl-dev \
     libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev librsvg2-dev \
     libayatana-appindicator3-dev
```

**Windows**: Microsoft C++ Build Tools, and the WebView2 runtime (already present
on Windows 11). Build on Windows itself — Tauri cannot cross-compile there from
Linux.

On Linux, `libappindicator` is what draws the tray icon; without it, closing the
window leaves you no way back to the console (the API keeps serving).

### 2. Build

```sh
git clone https://github.com/vhidvz/payment-pos-app.git
cd payment-pos-app
pnpm install
pnpm tauri build
```

The first build compiles Rust from scratch — give it a few minutes. Installers
land in `src-tauri/target/release/bundle/`. `node scripts/check-appimage.mjs` checks that an
AppImage carries no library that must come from the host (today: `libwayland`) and that its
entry program is a real binary; the release workflow runs it on every build.

`pnpm dev` serves the console in a browser against the API on port 4373; set
`VITE_LEDGER_API=http://127.0.0.1:<port>` to point it at a `posd` started elsewhere.

### 3. Install and start

**Arch, Manjaro, and every other Linux — use the AppImage.** Make it executable
and open it. The first time it runs it installs itself and starts the background
API; you are done. Nothing needs a password.

```sh
cd src-tauri/target/release/bundle/appimage
chmod +x "Ledger POS_<version>_amd64.AppImage"
./"Ledger POS_<version>_amd64.AppImage"
```

It copies itself to `~/.local/bin/ledger-pos.AppImage`, writes the menu entry and
icons, puts `posd` beside it and runs it as the systemd user service `posd.service`
(started at login, and at boot where logind allows it; restarted if it stops) — all
in your home directory. From then on the API simply answers; launch **Ledger POS**
from the menu when you want the console. On a machine without a desktop,
`./"Ledger POS_<version>_amd64.AppImage" --install` does the same from a terminal.

The same thing without the window, for setting up several machines:

```sh
./"Ledger POS_<version>_amd64.AppImage" --install     # --uninstall, --install-status, --version
```

`--uninstall` takes back exactly those files and leaves your settings alone.

> **One catch:** `sudo` does not search `~/.local/bin`, so the administrator
> commands below need the full path after an AppImage install —
> `sudo ~/.local/bin/posd admin status`. Package installs put `posd` in
> `/usr/bin`, where plain `sudo posd …` works.

**Distribution packages**, from `src-tauri/target/release/bundle/`:

| System | Command |
| --- | --- |
| Debian / Ubuntu | `sudo apt install "./deb/Ledger POS_<version>_amd64.deb"` |
| Fedora / RHEL | `sudo rpm -i "./rpm/Ledger POS-<version>-1.x86_64.rpm"` |
| Windows | run `msi/Ledger POS_<version>_x64_en-US.msi` |

These put `payment-pos-app` and `posd` in `/usr/bin` and add **Ledger POS** to
the application menu — the package manager does the whole job, so there is no
wizard and nothing further to do. Arch and Manjaro take neither format; use the
AppImage above.

## Updating

**AppImage:** open the new file. If an older version is installed it offers **Update and
restart**: the running copy finishes any sale in progress, closes, and the new version starts in
its place — from the menu, as before. The same from a terminal, for scripts:

```sh
./"Ledger POS_<version>_amd64.AppImage" --update
~/.local/bin/ledger-pos.AppImage --rollback        # the previous version, kept for one rollback
```

The update lets the payment in progress finish, then restarts the background API on the new
version by itself. Opening an *older* file never replaces a newer install; `--install
--allow-downgrade` does, on purpose.

**Packages:** install the new `.deb`, `.rpm` or `.msi` over the old one; the next start of the console moves the background API onto it.

Either way your settings carry over. On the first start each data file is brought up to date and
the original is kept beside it as `<file>.v<N>.bak`; the console says once what changed. A file
written by a *newer* version is never overwritten — settings turn read-only, and a newer
administrator file keeps the console locked — so going back a version never overwrites what the
newer one wrote. One exception: a version from before 1.0 cannot read the 1.0 webhook outbox and
sets it aside as `events-outbox.json.invalid`, so deliveries still queued at that moment are not
sent.

## Setup

The app starts on the sandbox, so everything works before hardware is involved.
For a real terminal: **Providers → Saman SSP1126**, set **host** (its IP) and
**port** (`1197`), *Save*, then *Make active*. Serial instead? Set **transport**
to `serial` and give the device **path**.

The sidebar shows a live terminal light. Green means it is answering.

> **After every power-on, put a card in the terminal once — you can cancel it.**
> An SSP1126 does not open its link to the PC when it boots; it opens it the
> first time a card wakes its payment application, and keeps it open afterwards.
> Until then it refuses every connection and the app reports
> `terminal_unreachable`. Once per power-on, not once per sale.

### Two readers on one PC

A PC may drive several terminals at once — two SSP1126s included, say one an online shop handed
over for its orders and the shop's own at the counter. **Providers → Add a reader**: pick its
kind and a name (`a-z`, `0-9`, `-`, up to 32 characters; `active` is reserved, and a kind's
own name — `saman-ssp1126`, `sandbox` — is only ever a reader of that kind), then set its
address on its page. Each reader answers at its own name —
`/api/v1/providers/counter/functions/purchase/invoke` — and keeps its own connection, so two
sales run side by side; `/api/v1/providers/active/…` still means the active reader. Two readers
never point at one terminal (the same IP and port, or the same serial port). A reader is
removed only when it is neither the active one nor in the middle of a sale. Any other name says
nothing of what the reader drives: read its `kind` (and a receipt's `providerKind`).

Settings from 1.2 become one reader per kind, named after it, so every URL a caller used still
answers. The file keeps a copy of those readers' settings in 1.2's `providers.configs`, so a
rollback to 1.2 still finds its terminal; this version never reads that copy — edit
`providers.instances`. A `PUT /api/v1/settings` that leaves out `providers.instances` (1.2's
shape, or `active` alone) keeps every reader; one that sends it replaces the list, so read the
settings fresh right before writing them.

## API

Base URL `http://127.0.0.1:4373`. Interactive docs at **`/docs`**.

```sh
curl -X PUT localhost:4373/api/v1/providers/saman-ssp1126/config \
  -H 'content-type: application/json' \
  -d '{"transport":"tcp","host":"192.168.1.198","port":1197}'

curl -X POST localhost:4373/api/v1/providers/saman-ssp1126/functions/purchase/invoke \
  -H 'content-type: application/json' \
  -d '{"mainAmount":10000,"referenceData":"ORDER-1001"}'
```

| Method | Path | Purpose |
| --- | --- | --- |
| GET | `/api/v1/health` | Is it alive |
| GET | `/api/v1/system` | Version, active terminal, server address, settings file, data-file state |
| GET/PUT | `/api/v1/settings` | Read / replace all settings |
| GET | `/api/v1/activity` | Recent operations |
| GET | `/api/v1/providers` | The readers on this PC, each with its `kind` |
| POST | `/api/v1/providers` | Add a reader: `{ id, kind, config }` |
| GET/PUT | `/api/v1/providers/active` | Read / switch the active reader |
| GET/DELETE | `/api/v1/providers/{id}` | Everything about one reader / remove it (never the active one, never mid-sale) |
| GET/PUT | `/api/v1/providers/{id}/config` | Read / change its configuration |
| GET | `/api/v1/providers/{id}/link` | Is the terminal reachable right now |
| GET | `/api/v1/providers/{id}/functions[/{fn}]` | Operation catalogue / one operation |
| POST | `/api/v1/providers/{id}/functions/{fn}/invoke` | Run an operation |
| POST | `/api/v1/providers/active/functions/{fn}/invoke` | Run it on the active terminal |
| GET | `/api/v1/auth/status` | Is a password set, are you locked |
| POST | `/api/v1/auth/unlock` · `/lock` | Get / give up a token |
| GET | `/api/v1/events` | Webhooks, receipt signing, delivery state, event types, admin-file permissions (no secrets) |

**Use generous timeouts** — card operations block until the cardholder acts, up
to about two minutes. Only one transaction runs per terminal at a time.

Failures are `{ "code": "...", "error": "..." }`:

`400 invalid_params` · `401 locked` `invalid_password` · `404 unknown_provider`
`unknown_function` · `409 busy` · `409 settings_read_only` (settings written by a newer
version) · `409 admin_file_newer` (the console stays locked) · `412 not_configured`
`no_password_set` · `502 execution_failed` (terminal reached, operation failed) ·
`503 terminal_unreachable` (terminal not accepting connections) · `503 updating` (closing for an
update — retry in a moment)

## Settings

All in `~/.config/ledger-pos/settings.json` (`%APPDATA%\\ledger-pos\\settings.json` on
Windows) — editable in the app, over the API,
or by hand. Beside it: `events-outbox.json` (undelivered webhooks) and `state.json` (the last
version that ran). Each file carries a `schemaVersion`; *Settings → About* shows how each one
stands. Changing the API host/port rebinds immediately; if the new address
cannot be used it falls back to the last working one and reports why in
`/api/v1/system`, so you cannot lock yourself out.

Only `posd` ever listens on the API port — the console binds nothing, so the two
never compete for it. Closing or quitting the window leaves the API serving;
*Settings → Open in the tray at login* brings the console back to the tray at login.
Without systemd the console starts `posd` itself (and at login through an XDG
autostart entry); a debug build keeps it as a child of the window
(`LEDGER_POS_DAEMON=service|detached|child` overrides).

## Locking the app

Optional and off by default. Only someone with `sudo` can set or remove the
password; anyone who knows it can unlock the console; everyone else can look but
not change anything.

**In the app:** *Security → Application lock* sets, changes or removes the password and the
auto-lock time. Your system asks for the administrator's password (the one for `sudo`) in its
own dialog — the console runs exactly the commands below through the system's `pkexec`. It only
hands the administrator a `posd` that root alone can change, of the console's own version: a
package install's `/usr/bin/posd` qualifies; after an AppImage install, make the root-owned copy
once — `sudo install -o root -g root -m 755 ~/.local/bin/posd /usr/local/bin/posd` (again after
each update; the console says when). Otherwise anyone sharing the desktop account could swap
`~/.local/bin/posd` and have the administrator's password run it — which is also why `sudo
~/.local/bin/posd …` below deserves the same care. Where it cannot ask (Windows, no polkit agent,
no trusted copy), it shows the command to run instead. From a terminal:

```sh
sudo posd admin set-password      # asks twice, shows nothing as you type
sudo posd admin clear-password    # forgot it? this is the way back
sudo posd admin auto-lock 15      # idle minutes before re-locking; 0 never
sudo posd admin status
```

After an AppImage install, give the full path — `sudo` does not look in
`~/.local/bin`: `sudo ~/.local/bin/posd admin set-password`.

The hashed password goes in an administrator-only file — `/etc/ledger-pos/admin.json`
on Linux, `%ProgramData%\\ledger-pos\\admin.json` on Windows (run the commands from
an Administrator prompt there, without `sudo`). Deliberately not in
`settings.json`, which belongs to whoever runs the app and could otherwise be
edited to strip the password out.

| | While locked |
| --- | --- |
| Changing settings, terminal configuration or the active terminal, in the app **or** over the API | blocked |
| Running operations by hand in the Operations screen | blocked |
| `POST …/invoke` and every `GET` | **still works** |

So the till keeps trading while nobody at the counter can repoint the terminal.
Unlock with the padlock in the sidebar, or `POST /api/v1/auth/unlock` then send
`Authorization: Bearer <token>`. It re-locks on idle and on restart, and wrong
passwords are answered more slowly after the third try.

**This is an operational control, not a security boundary.** `/invoke` stays open
on purpose, so anyone with a terminal window on this machine can still drive the
payment terminal with `curl` — and `settings.json` belongs to the account the app
runs as, so a shell as *that* account can edit the terminal address regardless.
Separate accounts close those doors, `sudo` does not: run the daemon as its own
user (`User=ledgerpos`) and then `chgrp ledgerpos` + `chmod 640` the password
file.

## Events and signed receipts

Both optional, both off until an administrator turns them on, and neither
changes anything an existing integration reads. *Security* in the app adds, tests, pauses
and removes webhooks, shows recent deliveries, and turns receipts on, rotates or clears the
key — each secret shown once — through the same administrator prompt as the lock.

**Webhook events** tell a server somewhere else when this machine changes in a
way that matters to it — the lock opened, the password removed, the terminal
repointed, browser access widened:

```sh
sudo posd admin events add https://example.com/hooks/pos            # every event
sudo posd admin events add https://… --events security.*,settings.changed
sudo posd admin events list | remove <id> | enable <id> | disable <id> | test [<id>]
```

`disable` pauses a subscription without losing its secret; like `add` and `remove` it is
announced to the endpoints. Every `posd admin` command also takes `--json` right after `admin`
for a machine-readable answer, and `set-password --stdin` reads the password from stdin — the
console uses both.

`add` prints the signing secret once. Messages follow
[Standard Webhooks](https://www.standardwebhooks.com) — `webhook-id`,
`webhook-timestamp`, `webhook-signature: v1,…` — so any server verifies them with
an existing library. The body is `{ "type", "timestamp", "data" }`:

| Event | When |
| --- | --- |
| `app.started` · `app.stopping` | The app starts or quits |
| `security.unlocked` · `security.locked` | A session is opened or explicitly closed |
| `security.password_set` · `security.password_cleared` · `security.auto_lock_changed` | `posd admin` changed the lock |
| `settings.changed` | Any setting changed — `data.changed` names the paths, never the values |
| `events.config_changed` | Subscriptions changed — sent to the **old** endpoints too (by `posd admin` itself, at once), so a URL cannot be swapped quietly |
| `receipts.key_changed` | The receipt key was set, rotated or cleared |
| `webhook.test` | `posd admin events test` |

Every event carries `data.device`: the installation's id and its **posture** —
whether a password is set, whether the console is unlocked right now, and
`securityDigest`, a fingerprint of the settings a payment depends on (API
address, CORS, the active reader and its configuration), and `instanceDigests`,
each reader's own fingerprint by name. A reader's fingerprint covers nothing of
any other reader, so adding, changing or removing the shop's own reader never
moves the fingerprint of the one a receiver accepted; and an install upgraded
from 1.2 keeps its fingerprint exactly. A receiver that accepted a reader by
name rather than as the active one watches `instanceDigests[<that name>]` in
every event, as it does in receipts. The CORS part is the
saved `corsAllowedOrigins` list; the console's own origins (`tauri://localhost`,
`http://tauri.localhost`) are always allowed on top of it and are not part of
the fingerprint. A receiver that
recorded the fingerprint can tell from *any* later message that the machine is
no longer set up the way it accepted — including a `settings.json` edited by
hand while the app was off, which only shows as a new fingerprint in
`app.started`. Several settings changes in quick succession may arrive as one
`settings.changed`. Undelivered messages wait in `events-outbox.json` beside the
settings and are retried (5 s, doubling to 15 min) for 72 hours; redirects are not
followed. `GET /api/v1/events` shows each URL as scheme and host only, since a
webhook URL can carry a token.

**Signed receipts** let whoever receives a sale verify that this app produced it:

```sh
sudo posd admin receipt-key set [--kid <id>]     # prints the key once; again = rotate
sudo posd admin receipt-key clear
```

With a key set, every successful `invoke` on the **active** reader — and on any
other reader that drives a real terminal — gains `attestation`: a JWS (HS256,
header `kid`) whose claims are the request's and the reply's fields, the reader
(`provider`, its name, and `providerKind`), the device posture taken **before**
the operation started, `postureChanged` (whether it differed when the operation
ended), `iat` and a unique `jti`. A sandbox reader is signed only while it is
the active one. Verify the token with any JWT library and trust its claims rather
than the JSON around it; a receiver should also want `postureChanged: false`,
`provider` to be the reader it accepted (`posture.activeProvider` when it calls
the active one) and `posture.instanceDigests[provider]` to equal the fingerprint
it recorded for that reader, and should store `jti` against its own order so one
receipt pays for one sale.

**What this proves, and what it cannot.** Both live in the administrator file,
so an operator who cannot change the password cannot remove them. But the
secrets are as private as that file: by default every account on the machine
can read it (`posd admin status` says so) and could sign as this device — run
the daemon under its own account and narrow the file as *Locking the app*
describes. An administrator of the machine can always remove them, and a
stopped app or a cut network sends nothing: **the absence of an event is not
evidence that nothing changed.** Signed receipts are the stronger of the two,
because the posture travels with every sale.

## Troubleshooting

| Symptom | Fix |
| --- | --- |
| Terminal light red, `terminal_unreachable` | Put a card in the terminal once and cancel. Then check its IP and port. |
| Connection test fails but payments work | Some terminals ignore the test message; the app checks a second way, so a failure here is real. |
| `409 busy` | One transaction at a time — wait for the previous one. |
| A transaction occasionally takes ~20s | The terminal sometimes ignores the opening message; the app re-sends it automatically. Raise **firstAckAttempts** on the provider page if it still gives up. |
| API offline | Another program holds the port, or `posd` is still starting — the console's sidebar says which; if the port is taken, change it in Settings. |
| Forgot the password | *Security → Remove password*, or `sudo posd admin clear-password` on the machine. |
| Blank window right after start (Linux AppImage 1.0.0) | That AppImage bundled an old `libwayland` that stops a newer Mesa from loading its EGL (`Could not create default EGL display: EGL_BAD_PARAMETER`). Use a newer AppImage — builds now take it from the host. |
| `AppRun.wrapped: line 2: syntax error near unexpected token` (Linux AppImage 1.3.0) | The first 1.3.0 AppImage carried a download error page in place of its program. Download the AppImage from the release again — it has been rebuilt. |

## Security notes

- The API listens on `127.0.0.1` and does not authenticate payments even with the
  lock on — anything on this machine can drive the terminal. Change `server.host`
  only if you accept that other machines can too.
- `corsAllowAll` would let any web page you visit call the API from your browser.
- The link to the terminal is checked for corruption but **not encrypted**. Keep
  it on a network you trust.

## Releasing

```sh
pnpm release 1.1.0               # sets the version everywhere, moves [Unreleased] into [1.1.0]
git commit -am "Release 1.1.0"   # on a branch; merge it to main
git tag v1.1.0 && git push origin main v1.1.0
```

The tag builds every package into a **draft** GitHub release with the CHANGELOG section as its
text; check the files, then publish. *Actions → release → Run workflow* builds the same packages
without a release, to try them before tagging.

## License

Copyright (c) 2026 Vahid V. Released under the MIT License — see [LICENSE](./LICENSE).
