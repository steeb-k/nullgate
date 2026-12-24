# CLAUDE.md — agent guide for Nullgate (iroh-private-network)

Read this before changing anything. It is the authoritative guide for how this repo is built,
how features are added, and how they must be documented. Keep it accurate — if you change the
architecture or workflow, update this file in the same change.

## What this is
A peer-to-peer virtual LAN over [iroh](https://www.iroh.computer): connect your own devices into
a private `10.99.0.0/24` network so you can RDP/SSH/etc. to one machine directly, instead of
routing all traffic through a home VPN. No accounts, no central server. Desktop today (Windows +
Linux; macOS buildable, Android planned).

User-facing intro: `README.md`. Design: `docs/architecture.md`, `docs/security.md`. Build/
packaging: `docs/building.md`. How to contribute a feature: `docs/development.md`.

## Architecture (where things live)
Rust workspace; each crate has one job. A feature usually flows through these layers in order:

| Crate | Role | You touch it to… |
|-------|------|------------------|
| `ipn-core` | Engine: iroh node, signed roster (iroh-docs), admission + emoji SAS, presence, TUN routing. UI/IPC-agnostic. | add/change actual behavior; **all security logic lives here** |
| `ipn-ipc` | Wire protocol (`IpcRequest`/`IpcResponse`/`IpcEvent`) + transport (named pipe / unix socket). Depends on `ipn-core` only for display DTOs. | expose a new engine action/event to clients |
| `ipn-daemon` | Privileged process: owns the engine + TUN, serves IPC. Windows service + foreground modes. | route a new request to the engine |
| `ipn-cli` | Headless IPC client (testing/scripting). | add a command for the new action |
| `ipn-gui` | **Nullgate** — the GTK4 + libadwaita app (binary `nullgate`), unprivileged IPC client. The product name in UI/docs is "Nullgate"; `ipn-gui` stays as the codebase codename. The **same binary** also runs as the headless **tray agent** (`nullgate --agent`, `agent.rs`): it owns the tray + notifications and launches the GUI on demand. Also owns **optional per-device actions** (`actions.rs`) — the one feature with no engine/IPC layer at all (see the gotcha). | surface the feature in the UI (window) or the tray/notifications (agent) |
| `ipn-mobile` | UniFFI facade (`cdylib` `ipn_mobile`) wrapping `ipn-core` in-process for **Android** — no daemon/IPC. Exposes `MobileEngine` + an `EventListener` callback; the engine drives the `VpnService` TUN via fd injection. | expose an engine action/event to the Android app |

The **Android app** lives in `android/` (Kotlin/Compose over `ipn-mobile`; binary product name
"Nullgate", appId `io.github.steeb_k.nullgate`). It runs the engine in-process inside a foreground
`VpnService` and routes a split tunnel for `10.99.0.0/24`. See `docs/android-packaging.md`. On
Android, `ipn-core` compiles with `keyring`/geo gated out (file-backed secrets, no geolocation) and
takes its display name from `set_device_name_override` (OS hostname is meaningless there); routing
uses `RealTun::from_fd` over the `VpnService` fd plus `Engine::{assigned_ip, attach_tun_fd,
detach_tun}` and the `EngineEvent::Tun{Setup,Teardown}Required` events.

Key module map in `ipn-core/src`: `engine.rs` (orchestration + public API), `roster.rs`
(signed membership `ipn-roster-v2` — roles Peer/Controller, invites, static-IP assignment, role
rules), `membership.rs` (roster over iroh-docs; `load_entries` also feeds the derived audit log),
`admission.rs` (PSK + SAS), `network.rs` (secret derivation + ticket w/ invite nonce), `node.rs`
(iroh node), `router.rs` + `tun_device.rs` (data plane), `conntrack.rs` (one-way "disable remote
access" block), `presence.rs` (gossip presence + access/hidden flags), `relays.rs` (custom relay
servers: per-device `relays.cbor` w/ optional Bearer tokens, preferred/only policy, the
`PreferMyRelaySelector` path selector — needs iroh's `unstable-custom-transports` feature, pinned
in the root `Cargo.toml`; `desired_relay_configs()` is the single source of the relay map for both
bind and live edits; the map is pushed to the live endpoint off the request path by
`engine::apply_relay_map`; `probe_relay()` validates a relay + token from a *throwaway* endpoint
before saving — never the live one, and it is the only way to test a token, which is checked after
the websocket upgrade, not on it).

Roles: **Originator** = master-key possession (orthogonal to roster role); roster roles are
**Peer** and **Controller**. Controllers add/remove Peers + issue Peer invites; only the
originator issues Controller invites (always single-use), rotates, deletes, or views the key. The
admin **activity log** is a 30-day view derived from the signed roster history (all tiers can
view). Per-device **disable-remote-access** (one-way, conntrack-enforced) and **hide** (UI-only
courtesy) toggles ride in presence.

## Build / run / test
```sh
# Dev (two processes): daemon is privileged, GUI is not.
#   Linux once: sudo setcap cap_net_admin,cap_net_raw+ep target/debug/ipn-daemon
cargo run -p ipn-daemon            # Windows: from an elevated shell
cargo run -p ipn-gui

cargo build --workspace            # everything
cargo test -p ipn-core             # unit tests (fast, no network)
# e2e tests open real iroh endpoints, so they are #[ignore]d:
cargo test -p ipn-core --test engine_e2e -- --ignored
cargo test -p ipn-core --test delete_e2e -- --ignored
cargo test -p ipn-core --test rotate_e2e -- --ignored

# Android soak harness (long-running reliability/data tests on the emulator against an
# isolated desktop daemon; zero app changes needed — see scripts/soak/README.md):
pwsh -File scripts/soak/setup-soak.ps1     # one-time; interactive join on the emulator
pwsh -File scripts/soak/run-soak.ps1 -Scenario blackhole -Cycles 12 -WithDoze  # elevated shell

# Android (needs JDK 17 + Android SDK 35 + NDK r27c + cargo-ndk + the 3 android rust targets):
cargo ndk -t arm64-v8a build -p ipn-core      # quick cross-compile sanity check
pwsh -File scripts/run-android.ps1            # build APK + install + launch (emulator AVD seed_api35)
#   or: cd android && ./gradlew :app:assembleDebug   ; see docs/android-packaging.md
```
Packaging + releases: see `docs/releasing.md` (+ `windows-/linux-/macos-/android-packaging.md`). From
0.1.0 we ship real installers with auto-update: **code-signed Windows MSIs** for x86_64 **and
ARM64** (`scripts/build-msi.ps1 [-Arch arm64]`, Azure Trusted Signing — ARM64 is cross-built on the
x86_64 box; ship both or neither, as the updater won't cross architectures), a **Linux**
system-service tarball (`scripts/package-linux.sh` + `packaging/linux/nullgatectl`) plus a `.deb` and
`.rpm` built from its staged tree by nfpm (`scripts/package-linux-native.sh`, `packaging/linux/nfpm.yaml`)
and an Arch `.pkg.tar.zst` plus an AUR source package (`packaging/arch/PKGBUILD`, pushed by hand via
`scripts/aur-prepare.sh`); the deb/rpm/Arch assets feed signed apt/dnf/zypper/pacman repos on
apps.kznjk.com, which a timer on that host pulls from `releases/latest` (nothing here pushes), and a **macOS**
universal `.app` tarball
(`scripts/setup-conda-macos.sh` once to build the conda-forge GTK env, then
`scripts/package-macos.sh`, built on a Mac). Releases are **built and published by CI from a tag** to the **public** `steeb-k/nullgate` repo;
the in-product updaters + `install.sh` read its `releases/latest`. `docs/ci-release.md` is the
authority: `.github/workflows/release.yml` (tag push / dispatch) calls the reusable `build.yml`
(linux, arch, android, macos, windows jobs), gates on the same checks as `ci.yml`, and publishes **one**
release with all eight assets in a single `gh release create`. Signing happens in CI: Windows via
Azure Trusted Signing over OIDC (`environment: release` is the federated-credential subject, not a
gate), macOS via a Developer ID from secrets + notarization + stapling, Android via the release
keystore. The git-ignored `artifact-signing-metadata.json` is for a laptop's own `az login`;
`scripts/artifact-signing-metadata.ci.json` is the committed CI copy. Building by hand
(`scripts/build-msi.ps1`, `scripts/package-linux.sh`, `scripts/package-macos.sh`) is the fallback.
**Only `release.yml` ships**, only from a tag or an explicit dispatch naming one; no other workflow
may sign or upload an artifact. Both updaters now verify what they download (Authenticode `Valid`
on Windows; `codesign --verify` + a matching Team ID on macOS) — keep that.

Check-only CI still runs on push + PR and emits no artifact:
- `.github/workflows/ci.yml` — `cargo build --workspace --locked --all-targets` then
  `cargo test --workspace --locked` on ubuntu. Installs `libgtk-4-dev libadwaita-1-dev
  libdbus-1-dev`: all three are link-time requirements of `ipn-gui` (the last via `ksni`, which
  reaches `libdbus-sys` through the `dbus` crate). No display server is needed — the GUI's tests
  are pure logic and nothing calls `gtk::init`.
- `.github/workflows/cargo-deny.yml` — supply-chain checks (advisories, licenses, sources).
  `deny.toml`'s `ignore` list is the open-advisory backlog; removing an entry is how one gets
  fixed.

The e2e tests stay `#[ignore]`d and do not run in CI — they open real iroh endpoints.

## Adding a feature — the workflow
1. **Engine first.** Implement the behavior as a method on `Engine` in `ipn-core` (or a new
   module). Emit `EngineEvent::Changed` (or a specific event) when state changes. Keep all
   mutable state behind the existing async `Mutex`; do network I/O off-lock.
2. **Tests with it.** Add `#[cfg(test)]` unit tests in `ipn-core`. If the feature affects
   membership, connectivity, or revocation, add or extend an **ignored e2e smoke test** under
   `crates/ipn-core/tests/` that proves the real-world property (see `delete_e2e`/`rotate_e2e`
   as templates — especially: a removed/booted device must end with **zero live connections**
   and no visibility).
3. **Expose over IPC.** Add a variant to `IpcRequest` (and `IpcResponse`/`IpcEvent` if needed)
   in `ipn-ipc`, then handle it in `ipn-daemon`'s `handle_request` / `map_event`.
4. **CLI.** Add the command to `ipn-cli` (cheapest way to test the IPC path headlessly).
5. **GUI.** Add a `UiMsg`/control path in `ipn-gui` and render it. Never block the GTK thread —
   issue requests via `Net::request` and update on the `async-channel`.
6. **Document it (required, same change).** See the rule below.
7. **Release** by bumping the version (workspace + Android literals + CHANGELOG heading) and
   pushing a `v<ver>` tag; CI builds and publishes (`docs/releasing.md`).

### Definition of done
A feature isn't done until: it compiles on Windows **and** Linux; `cargo test -p ipn-core`
passes and any relevant e2e smoke test passes; **docs are updated**; a `CHANGELOG.md` entry is
added.

## Documentation rules (do this in the same change as the code)
- **User-visible behavior** → update `README.md` ("What it does" / "Using it") in plain,
  non-jargon language aimed at a mildly-technical user. Keep implementation detail out of it.
- **Design/mechanism** → update the right file in `docs/` (`architecture.md` for components/
  data flow, `security.md` for trust/identity/revocation, `building.md` for build/test,
  `releasing.md` for packaging/release).
- **Always** → add a `CHANGELOG.md` entry under `## [Unreleased]`.
- Keep README friendly and `docs/` precise. If you move detail out of README, link to the doc.
- If you change crates, commands, or this workflow, update this `CLAUDE.md`.

## Conventions
- Errors: `anyhow` in engine/daemon/cli; `io::Result` in transport; the GUI maps failures to a
  toast. Don't `unwrap()` on fallible I/O in long-running paths.
- Comments explain **why**, not what; match the density/voice of the surrounding file.
- The iroh ecosystem crates (`iroh`, `iroh-docs`, `iroh-gossip`, `iroh-blobs`, `iroh-tickets`,
  `iroh-mdns-address-lookup`) are pinned **together** in the root `Cargo.toml` and must be
  bumped together — after a bump run `cargo tree -d` and confirm a single `iroh-base`.
- **`iroh` comes from crates.io and must stay at 1.4 or later.** 1.0.0 to 1.3 have the
  `pending_open_paths` bug (see the gotcha); until 0.8.0 we carried a fork (`steeb-k/iroh`, branch
  `nullgate-1.0.0`) for it. Upstream fixed it in 1.4.0, so there is no `[patch.crates-io]` now.
  `iroh-docs` 0.101 is the newest release and caps `iroh-blobs` at 0.103.x and `iroh-gossip` at
  0.101, but accepts any `iroh` 1.x.
- **`iroh-docs` is vendored and patched** (`vendor/iroh-docs`, `[patch.crates-io]`): 0.101.0 on
  iroh 1.7 reports every outgoing sync as failed at its final `read_to_end(0)`. One hunk, marked
  `NULLGATE PATCH`; `vendor/README.md` has the reason and the re-vendoring steps. Drop it when
  upstream fixes the call.
- iroh 1.7's default features include `tls-ring-ml-kem`: hybrid post-quantum key exchange
  between peers, negotiated only when both ends have it.
- A member's signing key **is** its NodeId (ed25519); the originator master key is separate.
- Verified iroh API notes live in the maintainer's agent memory; when unsure, read the
  cached crate source under `~/.cargo/registry/src/.../iroh-<version>` rather than guessing.

## Gotchas
- **The daemon's memory blow-ups were iroh's `pending_open_paths` fan-out, NOT the mapped-address
  cache — fixed upstream in iroh 1.4.0.** For 0.2.3–0.7.0 the watchdog restarts were blamed
  on iroh#4293 (never-evicted `AddrMap`). That map is per remote *node* and can't outgrow the roster;
  the real bug is iroh#4390 (`remote_state.rs`): a path-open that fails with `MaxPathIdReached` /
  `RemoteCidsExhausted` is re-queued once **per connection to the remote** and retried every 333 ms,
  so with ≥2 connections to a peer the queue multiplies every tick. Nullgate always has several
  (mesh + gossip + docs + blobs ALPNs), and peers' unroutable candidates (v6 on a v4-only host, the
  `10.99.0.x` TUN addresses) keep the 8-path budget pinned. It's CPU-bound, so it reads as 10–40
  MB/s, and it is a `trace!`, so the log shows nothing. Upstream fixed it in 1.4.0 (PR #4551: an
  address is queued once, no cap). Before that we carried a fork that deduped and capped the queue
  at 64. Don't pin `iroh` below 1.4, and don't re-explain a watchdog trip with #4293.
- **TUN needs privilege.** Tests and headless runs set `NULLGATE_DISABLE_TUN=1`; the engine honors
  it and skips creating a real interface. Always set it in automated tests.
- **Two signing traps CI already dodges — don't "simplify" them away.** (1) Windows: the Azure OIDC
  assertion lives 5 min; a build longer than the access token (~1 h) makes signtool fail with an
  unreadable `SignerSign() 0x80004005` on refresh. `build.yml` therefore logs in twice — early (so a
  2-second signing probe fails fast) and again right before `build-msi.ps1 -SkipBuild` signs. (2)
  macOS: sign *after* lipo, never before (a signature covers all slices), with `--timestamp
  --options runtime` (notarization rejects anything else), and staple the ticket to the `.app`
  before tarring (a ticket on a `.dmg` doesn't travel inside a tarball). The CI certificate is a
  second Developer ID under the same team; `nullgatectl` compares Team IDs, so that is invisible.
- **`insert_relay`/`remove_relay` can block for *minutes*. Never `.await` them on a request path.**
  They look like setters but each awaits iroh's bounded socket-actor channel (`mpsc::channel(256)`),
  and that actor blocks on a per-remote `RemoteStateActor` (inbox of 16), which blocks on
  `poll_send` into the relay transport, which returns `Pending` **forever** while a relay client
  can't drain — e.g. a token-gated relay answering `401`. One peer stuck on a dead relay path backs
  up the entire chain. This is what made `relay add` hang for 20+ minutes on a live mesh (and only
  there: an *idle* endpoint has no peer traffic to wedge the actor, so it reproduces in 4 ms). Two
  consequences: (1) the endpoint work belongs in a spawned task (`engine::apply_relay_map`) with a
  **per-call** timeout — never one timeout for the batch, because the calls are sequential and the
  map mutation happens on the *first poll* before the blocking await, so one stuck call would stop
  every later insert from ever being polled and leave the map half-written; (2) the whole pass is
  idempotent, which is what lets it simply be retried.
- **A relay map change does not evict the home relay you're already on.** iroh advertises exactly
  one relay (the home relay, picked by latency), and when a net-report finds nothing reachable it
  *re-injects the current home relay* as the preferred one (`handle_net_report_report` in
  `iroh-1.0.0/src/socket.rs`), so the home relay only ever **moves** — it never clears. Removing it
  from the map stops it being probed or dialed afresh, but an endpoint already homed on it stays put
  until some other relay wins a report. So switching to `RelayPolicy::Only` while your custom relay
  is unreachable leaves the daemon on the public relay it was already using — the opposite of what
  `Only` promises. There's no iroh API to force it off; `engine::settle_home_relay` therefore waits
  ~60 s and reports `RelayApply::Failed` ("restart the daemon") rather than claiming a success we
  didn't get. Don't "simplify" that away.
- **A relay token cannot be applied live — iroh reads it only when it spawns the relay's actor.**
  `insert_relay` updates the map under a running `ActiveRelayActor`, which keeps the token it was
  born with; an actor with traffic or home status never exits, so the change never lands (field:
  denials continued unchanged 5 min after `relay add` with a good token, because iroh had already
  spawned a token-less actor for the URL a peer advertised). `set_relay_settings` therefore routes a
  new/changed token through `rebind_for_relay_tokens` → `rebuild_node` instead of `apply_relay_map`
  (`relays::token_change_needs_rebind` decides). Don't "optimize" that back to the live push.
- **Relay settings are per-device, and a half-deployed token-gated relay partitions the network.**
  They are not distributed through the roster. A device homed on your relay is reachable *only*
  there, so a peer without the token has no relay path to it and (hole-punching being
  relay-coordinated) usually no direct one either — while the relay is perfectly healthy. This
  actually happened, for three days. `Preferred` keeps the public relays in the map to bound it;
  both UIs warn; don't remove the warning.
- **The tray + notifications live in the agent, NOT the daemon or the GUI.** A system service can't
  draw UI in the user session (Windows session 0, root systemd/LaunchDaemon), so the tray can't be
  in the daemon; and tying it to the GUI made it vanish on close/crash. The persistent user-session
  piece is `nullgate --agent` (`ipn-gui/src/agent.rs`) — it owns `tray.rs` + `notify.rs` and
  launches the GUI on demand. When adding a tray item or notification, put it in the **agent**; the
  GUI window keeps only in-app `adw::Toast`s. The agent is a headless GApplication with a distinct
  app id (`…Nullgate.Agent`) and must stay `hold()`-ed (keep the guard, or `mem::forget` it — a
  dropped `ApplicationHoldGuard` quits it). The agent must be *running* for the tray to exist, so
  it's (re)launched from every session angle — **login** autostart (`--agent`), **GUI start**
  (`spawn_agent` in `main()`), and the **installers on install/upgrade** (`nullgatectl`
  `launch_agent_for_user`/`gui_agent_reload`; Windows via the updater's user-session relaunch).
  Single-instance makes every one of these a safe no-op if the agent is already up. The **daemon
  never launches it** (session 0 can't draw UI, and the agent's lifetime is independent of the
  daemon).
- **GApplication single-instance does nothing on macOS and cannot be trusted on Windows.** GLib
  implements it over a D-Bus session bus: macOS has none, so *every* launch becomes its own primary;
  Windows only has GLib's autolaunched one (`rundll32 …,g_win32_run_session_bus`, nonce-auth TCP,
  address in session-local shared memory), and that record **goes stale** — the helper dies or a
  temp cleaner deletes the `%TEMP%` nonce file — after which GLib keeps handing out the dead address
  instead of respawning, and every launch again becomes primary (field-observed: one extra tray icon
  per GUI start, wedged until logoff). Both long-lived roles therefore rebuild the guarantee on
  kernel objects on both OSes. macOS, `flock` in `macos_single_instance` (`ipn-gui/src/main.rs`):
  the **agent** takes `/tmp/nullgate-agent-<uid>.lock` (without it, each GUI start left another
  agent and another tray icon), and the **GUI** takes `/tmp/nullgate-gui-<uid>.lock` plus a
  `…-gui-<uid>.sock` that a second launch pokes so the existing window presents itself (without it,
  the tray's *Open Nullgate* opened a duplicate window). Windows, named kernel objects in
  `windows_single_instance` (same file): a `Local\…` **mutex per role** — only *existence* is
  tested, never ownership, and the object dies with its last handle, so a crash releases it like a
  dropped flock fd — plus a named auto-reset **event** the GUI primary waits on for the same
  "present yourself" poke. Only Linux still relies on GApplication's own path. Do **not** "simplify" `launch_gui` to `open -a Nullgate.app`: the agent runs
  the bundle's `CFBundleExecutable`, so Launch Services thinks the app is already running and
  activates the *headless agent* — the window never appears. Two corollaries for `nullgatectl`:
  stray GUI-spawned agents are not launchd jobs, so `launchctl bootout` won't stop them
  (`gui_agent_kill` pkills them and waits for the lock's fd to close); and `launchctl bootstrap` is a
  **no-op on an already-loaded job**, so always `bootout` first or a changed plist never takes effect
  (this stranded machines on the pre-0.2.0 `--minimized` job for months). The GUI is a normal single-instance window (closing it quits only the GUI). Verify on Windows:
  close the GUI → tray icon stays; the tray's *Open Nullgate* / *Check for updates* / *Restart
  Nullgate daemon* / *Quit Nullgate* all work; a notification click opens the window.
- **The tray's "Check for updates" goes through the daemon, and the daemon only *starts* the update
  job.** The agent is unprivileged, so it sends `CheckUpdate`/`StartUpdate` over IPC
  (`ipn-daemon/src/update.rs`). `StartUpdate` takes no arguments and starts the installer's existing
  job (systemd unit / scheduled task / LaunchDaemon). Don't make the daemon run the updater as a
  child (the updater stops the daemon; on systemd the child dies with the daemon's cgroup), and
  don't add parameters to the request (any local user can send it — see `docs/security.md`).
- **The GUI updates widgets in place — never reintroduce full-page rebuilds.** The main page is a
  build-once tree (`MainPage`/`build_main_page` in `ipn-gui/src/main.rs`); `apply_status` diffs
  member rows by node id, restyles dots/subtitles on live widgets, and re-sorts a `gtk::ListBox`
  (which moves rows without destroying them). History: the page used to be torn down + rebuilt on
  any change while status pushed several times a second — clicks landed on widgets destroyed
  mid-press ("clicking doesn't work") and keyboard focus snapped back to "Administration" (regressed
  ~4 times). Rules when touching the GUI: (1) update in place; if a panel must rebuild (only the
  admin flyout does), gate it on a signature of ONLY what it displays (`admin_signature`) and never
  put per-tick-volatile fields (last-seen, `observed_addr`, `direct`, IPs) in that signature;
  (2) keep the focus save/restore around `apply_status` (`focused_row_title`/`focus_row_by_title`);
  (3) **check on every build**: run the Windows GUI with a peer connected, rapid-click member rows
  (every click must land) and tab the member list (selection must NOT snap back to
  "Administration"). Engine/daemon side of the same story: presence mutators report whether
  user-visible state changed and `Changed` is only emitted then (plus a ~30s catch-all tick), and
  the daemon coalesces event bursts into one status push per 250ms quiet window — don't add
  unconditional `Changed` emits to hot paths.
- **A sleeping macOS laptop is not an offline one.** macOS takes a **dark wake** every few minutes on
  battery (Power Nap maintenance — *not* the "wake for network access"/`womp` setting, which is off
  on battery by default). The daemon is frozen, not stopped, so each dark wake used to resurrect the
  mesh for seconds and make every other device announce "came online" all night. `ipn-daemon/src/
  power.rs` now leaves the network before sleep and rejoins only on a **full** wake. Two things to
  know: (1) it must use `IOPMConnection` (`power/macos.rs`), **not** the documented
  `IORegisterForSystemPower` — the latter reports dark wake and real wake identically
  (`kIOMessageSystemHasPoweredOn` for both), which is precisely the distinction the fix needs; the
  IOPMConnection symbols are exported from IOKit but headerless, so the FFI is transcribed from
  Apple's open-source `IOPMLibPrivate.h` (only the low capability bits are used — they're
  cross-checked against the public `IOPM.h`). (2) The sleep callback **must finish the disconnect
  before it acknowledges** the event, or powerd freezes the machine mid-teardown. The `notify.rs`
  online-debounce cannot substitute for any of this: a laptop asleep for hours clears any debounce.
- **The mesh must never be tunnelled through itself, and three separate guards keep it that way.**
  iroh advertises *every* non-loopback local interface address as a direct-address candidate
  (netwatch filters only loopback/link-local/multicast — a TUN address is not special to it), and
  every member routes the whole `10.99.0.0/24`. So a peer's **virtual** IP is a reachable UDP
  address that iroh scores as a **direct** path and therefore prefers over the relay; for any peer
  without a real direct path (a phone on cellular) it wins outright. iroh's packets then go into
  our tunnel, the pump forwards them over the connection they belong to, and every keepalive the
  loop carries is re-tunnelled — it feeds itself. Field-measured on an *idle* desktop mesh:
  ~113 pkt/s, ~1.5 MB/min (~2 GB/day), almost all relayed to the phone, and **two ICMP packets
  started it**. The guards look redundant and are not: (1) `relays::VirtualSubnet` makes
  `PreferMyRelaySelector` skip any `FourTuple::Ip` in the active /24 — it is a *live handle* set on
  activate and cleared on `soft_disconnect` because the selector is fixed at bind, before a network
  exists; (2) `router::is_own_underlay` drops packets off the TUN whose **UDP source port** is one
  of `Endpoint::bound_sockets()` (the *destination* port belongs to the peer and must never match)
  — this is what holds when the address leaks anyway, and starving the path is what makes iroh
  retire it rather than keep it warm; (3) Android's `addDisallowedApplication(packageName)` keeps
  our own process out of our own tunnel entirely, as Tailscale does. Do **not** "simplify" this to
  an address-publishing filter: the N0 preset already publishes via `PkarrPublisher`, which defaults
  to `AddrFilter::relay_only()`, so DNS/pkarr never carried the IPs — the leak is
  `update_qnt_candidates`, which pushes the endpoint's whole local address set into QUIC
  NAT-traversal candidates over the connection, and no iroh API filters it. Watch `loop_drops=` in
  the `net-stats` line; a non-zero steady state means a guard regressed.
- **On Android, iroh gets no network-change signal and no cheap idle — both are fed from Kotlin.**
  (1) iroh's `netwatch` network monitor is a **no-op on Android** (netlink is restricted), so an
  endpoint bound before a Wi-Fi↔cellular switch or a foreign-VPN takeover keeps stale sockets/paths/
  relay conns forever — the "can't see peers until I toggle Always-on VPN" bug (only a process
  restart, which rebinds the endpoint, recovered). The fix is *not* to recreate `IrohNode`: iroh has
  `Endpoint::network_change()` for exactly this. `Engine::network_changed()` calls it **and** fires a
  one-shot recovery burst (`force_recover`: reseed the doc to *all* members, re-join gossip, expire
  dial backoff) because iroh silently drops the hint when its re-read interface state compares equal
  — keep both halves. Two guards on the burst that look like fat to trim and aren't: it is
  **rate-limited** (`RECOVERY_BURST_COOLDOWN_MS` — ConnectivityManager delivers storms on a flaky
  link and every un-throttled burst re-ran the full dial fan-out; the hint to iroh is still always
  forwarded), and it **expires** dial-backoff windows instead of `clear()`ing them (failure counts
  survive: a dead peer gets one immediate retry then resumes its 5-min spacing — a wholesale clear
  returned every dead peer to full-rate dialing on every blip, a top metered-data burner). The
  signal comes from `NetworkMonitor.kt` (`ConnectivityManager`), the only source Android exposes;
  it ignores our *own* tunnel in the default-network callback (its establish/teardown used to
  self-trigger a burst — foreign VPNs still register, which drives auto-resume), watches
  `NET_CAPABILITY_VALIDATED` (the only signal when a network stays up but stops *working*), and
  reports the **ordered set** of non-VPN networks as the VpnService's underlying networks (the old
  single-network last-callback-wins version mis-attributed Wi-Fi bytes to the mobile-data counter).
  The Android endpoint is also built lean in `node.rs` — minimal net-report, no portmapper, no mDNS
  — because iroh probes *hardest* when nothing is reachable (the broken-network HTTPS/DNS fallback
  plan ran every ~23 s forever); don't re-enable those on Android without re-measuring, and don't
  remove the once-a-minute `net-stats` log line — the soak harness asserts on it. Because the
  killer failure (post-doze socket death) produces **no edge at all**, recovery also has a
  level-triggered half: `HealthCheckReceiver` (doze-safe alarm, ~15 min) → `Engine::health_check`
  → burst, then `rebuild_node` — a full in-place iroh node replacement (`IrohNode::close` +
  fresh bind, same NodeId), the automated form of the manual VPN toggle. `Inner.node` is behind a
  lock for exactly this; access it via the `Inner::node()` snapshot, never hold the snapshot across
  long waits. The TUN pump's demand-dial kick (packet for an unconnected peer → backoff cleared +
  tick woken) is what makes recovery prompt when real traffic wants a peer. e2e:
  `health_check_rebuilds_and_reconnects`; field-shaped proof is the soak `blackhole` scenario
  (12/12 failures pre-fix — a post-fix run must pass it before this area is touched again). (2) The engine's maintenance tick + presence heartbeat are 3 s on
  desktop but **60 s in `Pace::Background`** (`Engine::set_pace`), switched by the app on screen/
  visibility; a `tick_notify` `Notify` wakes the slow loop early on a roster-doc live-sync event
  (the per-tick redb+blob roster rebuild is now event-gated, 30 s catch-all) or a network-change
  hint, so self-eviction stays prompt (the `delete_e2e`/`background_pace` tests guard this). Don't
  reintroduce an unconditional per-tick rebuild or a fixed 3 s cadence on mobile, and don't wake the
  tick on *every* heartbeat (that defeats Background) — only when it clears a real dial backoff. A
  peer's online dot is connection-derived, so throttling the heartbeat never changes visibility.
- **On Android, `onRevoke` (another VPN took over) quiesces, it doesn't sit connected.** While a
  foreign VPN owns routing our data plane is dead, so `EngineHolder.onVpnRevoked()` does
  `set_online(false)` (drops mesh + tunnel — a battery win and an honest offline dot) and auto-resumes
  from `NetworkMonitor` once the foreign VPN is gone, gated on a `userWantsOnline` flag so a
  deliberate offline is never overridden. The mDNS **multicast lock is foreground-only** (a held lock
  makes the Wi-Fi chip receive all multicast) and the foreground notification is re-posted only on a
  real text change. These are per-user, exec-free concerns — they stay in the service/`EngineHolder`,
  never the engine.
- **Per-device action buttons live in the GUI, NOT the daemon — on purpose.** `ipn-gui/src/
  actions.rs` stores them in the *user's* config dir (`actions.json`), and they never touch
  `ipn-core`/`ipn-ipc`. This looks like a violation of the engine-first workflow, and the obvious
  "fix" — a `SetAction` IPC request + an `actions.cbor` in the daemon, mirroring the existing
  `nicknames.cbor`/`notes.cbor` — is a **security regression**, so don't. A nickname is inert data;
  an action is an *executable command line*, spawned later by whichever user's GUI reads it back. The
  daemon runs as SYSTEM/root and its IPC socket is reachable by any local user, so putting exec
  strings behind it turns an inert local surface into a cross-user code-execution path. Keep them
  per-user, and keep the spawn shell-free (direct `Command`, quotes group, backslashes literal,
  placeholders expanded **per-token after** the split so a peer-supplied `hostname` can't become a
  second argument). Consequence: no CLI command for this feature (the daemon has no such state), and
  the tray agent — a different process from the GUI that edits the file — re-reads it on a 1s mtime
  poll.
- **Two traps inside `actions.rs` that look like tidying-up.** (1) The Windows "open in a terminal
  window" path sets `CREATE_NEW_CONSOLE` and **deliberately leaves stdio alone**. Adding the
  `Stdio::null()` calls the detached path uses (for symmetry — they look missing) makes Rust set
  `STARTF_USESTDHANDLES`, and the child then gets its console window *and* streams pointing at `NUL`:
  a terminal you can type into that never answers. A GUI-subsystem process has no std handles, which
  is exactly why omitting them lets Windows wire the child to the new console. (2) The 8 colors are
  the app's only *dynamic* CSS provider (regenerated on `StyleManager::notify::dark`), because GTK4
  CSS has no `@media` and libadwaita only auto-swaps its own named colors. The palette is **one vivid
  hex per color** (`ActionColor::vivid`), and everything else is *derived* from it: the 1px border is
  the vivid itself, the interior is it tinted toward white (light) or black (dark), and the text
  color follows the **theme, not the hue**. Don't reintroduce a per-hue text color or hand-pick the
  fills — a per-hue text color is what made yellow the one button that didn't match. Tests hold every
  fill (rest/hover/pressed × both themes) to WCAG AA and every border to a visible contrast against
  the card; they are what caught that a *pure* vivid yellow border is ~1.5:1 on a white card, which
  is why Yellow is a gold. Note `.ng-action` in `style.css` deliberately sets **no `border`** — the
  generated color classes own it, and a `border: none` there would flatten every button.
- **Native Linux packages (.deb/.rpm/AUR) are a second install *mode*, not just a second format.**
  They install to `/usr` and let the package manager own upgrades, so they ship **no update timer**,
  and `nullgatectl` refuses `--install/--update/--uninstall` when `/usr/bin/nullgate-daemon` exists
  without `/usr/local/bin/nullgate-daemon` (`pkg_managed`). They must **never coexist** with a
  tarball install: `/usr/local/bin` wins on `PATH` and `/etc/systemd/system` shadows the packaged
  unit, so the deb/rpm pre-install aborts and the AUR package warns. Three traps found in testing:
  (1) a replaced binary's `current_exe()` is `<path> (deleted)` on Linux, so every self-spawn in the
  GUI goes through `spawnable_exe()` — without it the tray agent could not relaunch after an upgrade
  or open the window, and the tray vanished until next login; (2) the PKGBUILD needs
  `options=('!lto')`, because makepkg's GCC LTO turns `ring`'s C objects into bitcode that rustc's
  `lld` cannot link; (3) dpkg reports a reinstall after `apt remove` as an upgrade, so `postrm`
  leaves `/var/lib/nullgate/.package-removed` for `postinst` to re-enable the service. Keep
  `nfpm.yaml` and the PKGBUILD's `package()` installing the same file set. The `.deb`/`.rpm` also
  add the apps.kznjk.com repository (`packaging/linux/repo/`), whose files must stay byte-identical
  to the host's `packages/static/` copies; the repositories are signed by their **own** key
  (`07E6…9F8D`), never a subkey of the flatpak key, because gpg would sign flatpak content with
  the newest subkey. Details: `docs/linux-packaging.md`.
- **GTK on Windows** comes from gvsbuild at `C:\gtk`; `pkg-config` must resolve `gtk4` and
  `libadwaita-1`. On Linux, install the `-dev` packages.
- **The Windows ARM64 build is two ABIs in one bundle, and that is not a mistake to tidy up.**
  gvsbuild is x64-only and vcpkg's `gtk` port explicitly excludes arm64-windows, so the only
  prebuilt GTK4 + libadwaita for Windows on ARM is **MSYS2's CLANGARM64** — which is mingw-ABI.
  So the **GUI** builds for `aarch64-pc-windows-gnullvm` while the **daemon + CLI** (no GTK
  dependency at all) stay on `aarch64-pc-windows-msvc`. Nothing is compromised by this: they are
  separate processes that only meet over a named pipe, so no ABI boundary is ever crossed inside a
  process. Everything cross-compiles from the x86_64 box (`scripts/build-arm64.ps1`,
  `fetch-gtk-msys2.ps1`, `build-msi.ps1 -Arch arm64`). Four traps: (1) `ring` needs `clang` on
  `PATH` for either aarch64 target — the only dep that does; (2) `winresource` passes no `--target`
  to `windres` for aarch64, so an unprefixed `windres` emits an **x64** object and the link dies
  with "machine type x64 conflicts with arm64" — `ipn-gui/build.rs` pins
  `aarch64-w64-mingw32-windres` when the *target* is aarch64; (3) MSYS2's `bin\` is a shared prefix
  for the whole dependency closure, not a curated GTK tree, so a blanket `*.dll` copy ships
  `libpython3.14.dll` — the bundler copies only the **import closure** of our binaries plus the
  pixbuf loaders (which GTK `dlopen`s rather than imports); (4) the ARM64 tree's GTK helper tools
  can't run on the build host, so the schemas/pixbuf caches are generated with the **x86_64 build of
  the same MSYS2 packages** (`fetch-gtk-msys2.ps1 -Env ucrt64`) — the bundler asserts the two loader
  sets match first. Since none of it can be launched here, `scripts/verify-bundle.ps1` reads every
  PE header to prove the bundle is single-architecture with no unresolvable imports; it runs on
  both arches. **Why bother at all:** under x64 emulation the app runs but `wintun`'s *kernel
  driver* can't load on an ARM64 kernel, so routing is silently dead — hence also why the updater
  picks its MSI by **OS** arch and never falls back across architectures.
- **GTK on macOS** comes from **conda-forge**, not Homebrew (`scripts/setup-conda-macos.sh` builds
  `.conda-gtk/{arm64,x86}`) — conda-forge's dylibs carry `minos 11.0` so the shipped `.app` runs on
  macOS 11+, whereas Homebrew stamps the build host's OS (e.g. `minos 26` on a macOS 26 box). Needs a
  `micromamba`/`mamba`/`conda` on PATH. The bundled `.app` finds its resources via `ipn-gui`'s
  `setup_runtime_env()` (sets `GSETTINGS_SCHEMA_DIR`/`GDK_PIXBUF_MODULE_FILE`/`FONTCONFIG_PATH`).
- **Windows service install needs UAC** and can't be exercised headlessly — verify the IPC path
  with the foreground daemon + `ipn-cli` instead.
- `.gitattributes` forces LF on `*.sh` so the WSL/Linux scripts survive a Windows checkout.
- Don't run the GUI as root/sudo on Linux (it loses the display); privilege belongs to the
  daemon (via `setcap`/service), not the GUI.
- Commit/push only when asked. Releases are `gh release` uploads of locally-built artifacts.
- **No AI attribution anywhere**: no `Co-Authored-By`, `Claude-Session`, "Generated with" lines or
  session links in commits, PRs, tags, release notes, or files. Commits carry the maintainer's
  identity only. If one slips in, rewrite the history to remove it.
