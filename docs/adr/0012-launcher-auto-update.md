# ADR-0012: Launcher form, update source, and auto-update security model

- **Status:** Proposed (decision-grade; no implementation in this ADR)
- **Date:** 2027-01-06
- **Depends on:** `docs/releases.md` (tag/release procedure), `.github/workflows/release.yml` (four release artifacts: 3 native tarballs + web bundle), ADR-0001 (crate split), ADR-0007 (snapshot envelope — saves live outside the install tree)
- **Inputs read:** `docs/releases.md`, `.github/workflows/release.yml`, `docs/PLAN-v0.2.md`, `requirements.md` ("launcher with auto update"), `docs/user-manual.md`, `docs/architecture.md`, workspace `Cargo.toml`
- **Research note:** `docs/research/launcher.md` did **not** exist on disk when this ADR was written (concurrent glimmer agent had not produced it). This decision is derived from the release pipeline, requirements and existing ADR contracts above and should be reconciled against that research when it lands.

## Context

`requirements.md` has one unchecked item with no design yet: **"launcher with auto update"**. The existing release pipeline (`release.yml`, triggered by `vX.Y.Z` tags) already produces exactly four artifacts per release:

- `stellar-demo-linux-x86_64.tar.gz`
- `stellar-demo-windows-x86_64.tar.gz`
- `stellar-demo-macos-arm64.tar.gz`
- `stellar-demo-web.tar.gz` (WASM + `index.html`, served over HTTP)

There is no launcher binary, no update manifest, no checksums beyond TLS, and no signing step anywhere in the pipeline. The game itself is a single native binary (or a browser bundle) with no network code, no account system and (today) no telemetry. Saves will live in the user's save directory via ADR-0007's snapshot files, separate from the install tree.

The design must therefore answer: what is the launcher, where do updates come from, how are they authenticated and applied safely on three OSes, what happens offline, and what is explicitly forbidden.

## Decision

### D1 — Launcher form: separate small Rust binary, no game engine linked

A new workspace pair of crates, **not** part of the game/wasm builds:

- `crates/stellar-updater` — library only: manifest parsing, Ed25519 signature verification, SHA-256 verification, archive extraction, install layout, atomic swap, rollback state machine, self-update staging. Depends only on `serde`, `serde_json`, `ed25519-dalek`, `sha2`, `ureq`+`rustls` (no OpenSSL), `flate2`/`tar`, `thiserror`. **No Bevy, no `stellar-engine`, no `stellar-physics`.** Headless-testable with `cargo test -p stellar-updater`.
- `crates/stellar-launcher` — thin `eframe`/`egui` window binary (single static window: current version, Play button, Check for updates / Update now, status line, "Install updates automatically" checkbox, Quit). Not Bevy UI: the launcher must start fast, be a few MB rather than tens, need no 3D pipeline or asset folder, and must not share a process with the simulation or GPU-heavy game code. `eframe` is used because it is pure Rust, cross-platform (X11/Wayland/Windows/macOS), and has no runtime webview dependency. The launcher binary is itself released through the same signed manifest (D6).

**Rejected: update-on-start embedded in `stellar-demo`.** Reasons: (1) a running executable cannot safely replace itself while the game holds it open, especially on Windows; (2) it forces TLS, signature verification, archive extraction and filesystem mutation code into the same process as untrusted network-driven game state, enlarging the attack surface and giving the game write access to its own install tree during play; (3) it gives no pre-flight version information and no recovery path when the new build fails to start; (4) it cannot help the web build anyway. The launcher is the **only** component that writes to the install tree; the game never touches the network for updates.

**Launcher lifecycle:** launcher spawns the installed demo binary as a child process (no shell, absolute path, inherited stdio for logs) and waits while the game runs. A health file path is passed via env (`STELLAR_HEALTH_FILE`); the demo writes it once after its first rendered frame (a tiny, non-update hook). If the child exits non-zero before the health file appears — or no health file within 60 s while the process is alive — the install is marked **unhealthy** and the previous version is restored (D4). On normal exit the launcher returns to its Play screen. No tray icon, no background daemon, no autostart entry, no "silent update while you play".

### D2 — Install layout: per-user, versioned directories + atomic pointer

Installs live in the **per-user data directory** (Linux `$XDG_DATA_HOME/stellar`, Windows `%LOCALAPPDATA%/stellar`, macOS `~/Library/Application Support/stellar`); **never** Program Files, never requires sudo/admin, never writes system directories, registry, or services.

```
stellar/
  versions/
    v0.3.0/stellar-demo(.exe)
    v0.2.1/stellar-demo(.exe)        # retained for rollback
  staging/<version>-<rand>/          # partial downloads/extractions
  state.json                         # {"current": "v0.3.0", "previous": "v0.2.1",
                                     #  "pending_health": "v0.3.0", "healthy": true}
  launcher/                          # launcher self-update staging (D6)
```

- `state.json` is updated only via write-temp → `fsync` → rename (atomic on the same filesystem), so a power loss leaves either the old or the new pointer, never a torn file.
- Version directories are content-addressed by version string and are immutable once installed.
- At most the current and previous version are kept (prune older after a version is confirmed healthy).
- Saves and settings are separate (`$XDG_DATA_HOME/stellar/saves`, etc. per ADR-0007) and are never deleted or modified by an update or rollback.

### D3 — Update source: GitHub Releases, signed manifest, checksum verification

**Source:** the repository's existing GitHub Releases (`github.com/fore5fire/stellar-engine`). The release workflow is extended to upload, alongside the four current artifacts:

- `latest.json` — canonical update manifest (the only entry point the launcher fetches);
- `latest.json.sig` — detached Ed25519 signature over the exact bytes of `latest.json`;
- `stellar-launcher-<os>-<arch>.tar.gz`/`.zip` — launcher binaries (bootstrap + self-update);
- the existing demo tarballs (names unchanged, so `docs/releases.md` stays truthful).

Manifest schema (v1, strict parse with unknown fields allowed for forward compat but unknown *channel* rejected):

```json
{
  "manifest_version": 1,
  "tag": "v0.3.0",
  "channel": "stable",
  "published_at": "2027-01-20T00:00:00Z",
  "assets": {
    "linux-x86_64":   { "url": "https://github.com/.../stellar-demo-linux-x86_64.tar.gz",
                        "sha256": "<64 hex>", "size": 12345678 },
    "windows-x86_64": { ... },
    "macos-arm64":    { ... }
  },
  "launcher": {
    "linux-x86_64":   { "url": "...", "sha256": "...", "size": ... },
    "windows-x86_64": { ... },
    "macos-arm64":    { ... }
  }
}
```

**Security decision (the trust root):**

1. The launcher embeds **two** Ed25519 public keys at compile time (current + next, for rotation). Private signing keys are **never** in the repository or on developer machines used for daily work; the release workflow reads the signing key from GitHub **protected-environment** secrets (`release` environment with required reviewers), or an offline key signs `latest.json` as a release step for higher-assurance releases. Rotation: publish a new launcher build carrying the new public key, then switch signing to the new key.
2. On every fetch the launcher verifies `latest.json.sig` over the exact manifest bytes **before parsing or acting on it**. Any signature failure (missing, malformed, unknown key, mismatch) is a hard failure: no update, no "continue anyway" override, status line shows "update signature verification failed".
3. Archive `sha256` and `size` come from the signed manifest and are verified **after download, before extraction**. A checksum alone without a signature proves nothing (whoever controls the manifest controls the checksum), so the signature is the sole authenticity root; TLS is transport hygiene, not the trust decision. HTTPS is still required, via `rustls` with bundled web roots; the URL must be `https://` on `github.com`/`objects.githubusercontent.com` (checked after redirects too).
4. **Tar extraction is hardened:** reject absolute paths, `..` components, symlinks/hardlinks, device files, and archives containing anything other than the single expected binary (plus optional README/licence); cap total extracted size; extract into `staging/` and verify the binary's SHA-256 against the manifest before moving it into `versions/<version>/`.

**Not rejected but not sufficient on their own:** GitHub release metadata/`releases/latest` API (unauthenticated, no signature) is never trusted for code; the manifest is the only update input. No package-manager integration (apt/flatpak/etc.) in v0.3.

### D4 — Update flow, atomic swap, rollback

1. **Read local state** (`state.json` / installed versions) and show current version. If no version installed, Play is disabled until a first install succeeds (network required for first install).
2. **Check** (on launcher start unless offline and no cached manifest; cached manifest honored for 24 h so repeated launches are light): `GET https://github.com/fore5fire/stellar-engine/releases/latest/download/latest.json` and `.sig`, verify signature (D3), require `channel == "stable"` (D7), parse semver, and compare to installed version. Update offered only if remote version is **strictly greater**; downgrade and reinstall of the same version are never automatic (a user-requested reinstall of the same version is allowed only if verified).
3. **Download** with explicit user confirmation (or automatically if "Install updates automatically" is enabled and the game is not running) into `staging/<version>-<rand>/`, streaming with a running SHA-256 and aborting above the manifest `size`. Network failure or hash mismatch leaves the existing install untouched and deletes `staging/`.
4. **Install**: extract to staging, verify binary hash, move directory to `versions/<version>/`, then atomically update `state.json` (`previous = old current`, `current = new version`, `pending_health = new version`). The old version directory is kept.
5. **Launch + health gate**: launcher spawns `versions/<version>/stellar-demo` with the health-file env. The demo writes the health file after its first rendered frame. When it appears, launcher clears `pending_health` (`healthy = true`). If the child exits non-zero before the health file appears, or the health file does not appear within 60 s, the launcher closes the child (if still alive), atomically points `current` back to `previous`, marks the failed version `unhealthy`, and shows "v0.3.0 failed to start — rolled back to v0.2.1" with a Retry option. Two consecutive health failures of the same version block automatic retry until the user explicitly chooses "Try again". No unverified or older version is ever substituted as "previous": rollback only ever targets a version that was itself verified and once healthy.
6. **Resume**: an interrupted download/extract leaves only `staging/` garbage; an interrupted swap is resolved by the atomic `state.json` rename. On startup the launcher deletes stale staging directories.

The launcher never forces an update, never kills a running game to update it, and never updates while the game process is alive.

### D5 — Offline behaviour

- With a verified installed version: **fully playable offline**. The launcher does not block Play on a failed network check; a failed check is a non-blocking status line ("offline — playing v0.3.0") and Play launches immediately.
- No background downloader: nothing is fetched unless the launcher is open and checking; no scheduled tasks/daemons.
- Without any installed version and no network: the launcher states plainly that the first install requires a connection, and offers no fake progress.
- Network errors, HTTP errors, timeouts and DNS failures all collapse to the same non-fatal "could not check for updates" state. Only signature/verification failures on an update the user actually attempted produce a persistent warning.

### D6 — Self-update

The launcher updates itself through the same signed manifest (`launcher.<target>` entries) and the same verification path as the game, with two extra constraints:

- Self-update is **staged, never in-place while running**. The new launcher binary is downloaded and verified into `launcher/pending/`, and swapped in by a tiny `--apply-pending` invocation at the *next* launcher start (on Unix `rename()` over the old path; on Windows keep the running exe, move the new one into the launcher directory on next start and delete the displaced `*.old`). The running launcher exits after spawning the game and never overwrites its own open image.
- The previous launcher binary is kept as `launcher/previous` so a launcher that fails to start can be restored by the user re-downloading the bootstrap artifact; automatic launcher rollback is out of scope for v0.3 and documented in the manual.

### D7 — Channel and version policy (stable only for v0.3)

- **Stable only in v0.3.** `latest.json` must declare `"channel": "stable"` and the tag must match `vMAJOR.MINOR.PATCH` with no pre-release suffix. Anything else (prereleases, drafts, `nightly`, `beta`, missing channel) is ignored with no warning dialog. Automated downgrade is forbidden; manual "reinstall this version" is allowed only from a signed manifest and only to a version that was previously installed.
- Future channels (`beta`, `nightly`) are not implemented in v0.3; if added later they must be opt-in, use separate install roots (`stellar-beta/`, `stellar-nightly/`), and never share `state.json` or saves with stable.
- Version comparison is semver; equal version = no-op. The launcher never jumps channels based on tags.

### D8 — What the launcher must never do

- **No telemetry, analytics, crash reporting, unique IDs, device fingerprints, or "anonymous usage statistics".** The only outbound request is `GET` of the manifest, its signature, and the explicitly requested asset from GitHub over TLS. No query parameters identifying the user, no user-agent beyond a plain product/version string.
- **No account requirement, login, registration, email, license key, DRM, ads, store, or third-party SDKs.** No cloud save.
- **No unsigned code execution and no verification bypass.** No "continue anyway" on signature/checksum failure, no fetching updates from any host other than the signed manifest's `https://github.com`/`objects.githubusercontent.com` URLs, no `http://`.
- **No privilege escalation:** no sudo/admin prompt, no writes outside the per-user data dir, no system services, no registry run keys, no autostart, no firewall/network configuration changes.
- **No reading or uploading user files** (saves, documents, browser data) and no modification of saves or settings during updates/rollback. No deleting the previous version until a new one is healthy.
- **No forced updates, no kill-while-playing, no background daemon/tray, no self-update in place while running.** No modifying the game binary after install.
- **No game-embedded updater:** `stellar-demo` never performs update network I/O or writes into the install tree.

### D9 — Web build: no launcher, stated explicitly

The WASM build (`stellar-demo-web.tar.gz`) has **no launcher and no auto-update**. It is a static bundle served over HTTP by the host; a browser sandbox cannot replace its own files. New versions are delivered by the host redeploying the bundle; the browser fetches the new version on **reload** (normal HTTP cache semantics; `index.html` served no-cache, hashed/versioned asset names where practical). There is no service worker, no client-side update check, no signature verification in the browser (the served origin is the trust boundary), and no version pointer on disk. The user-visible instruction is simply "refresh the page to get the latest version."

### D10 — Verification and tests

Headless (`cargo test -p stellar-updater`, no network, fixtures generated in tests):

- `valid_manifest_verifies`, `tampered_manifest_rejected`, `wrong_key_rejected`, `missing_sig_rejected`.
- `checksum_mismatch_aborts_without_touching_install`, `oversize_download_aborted`.
- `tar_traversal_and_symlinks_rejected`, `archive_with_extra_files_rejected`.
- `semver_compare_no_downgrade`, `prerelease_and_nonstable_ignored`.
- `atomic_pointer_survives_torn_write` (simulated interrupted write leaves old state), `staging_cleaned_on_startup`.
- `failed_health_rolls_back_to_previous`, `double_failure_blocks_auto_retry`, `rollback_target_was_healthy`.
- `offline_launch_uses_installed_version` (no network calls when manifest check fails).
- `self_update_staged_not_in_place`.

Manual/CI smoke: release workflow produces `latest.json` + `latest.json.sig`, launcher on each of the three native targets verifies/installs a test release into a temp data dir (`STELLAR_DATA_DIR` override for tests), rolls back on a deliberately broken test build, and launches offline.

## Consequences

- **Positive:** small, auditable update trust root independent of the game; cannot half-install or brick an install; rollback on failed launch; zero telemetry and zero account friction preserved as hard rules; stable-only policy avoids pre-release churn; web build exempt with no false promise of browser self-update; matches the existing GitHub Releases pipeline without introducing a new distribution service.
- **Costs:** one new crate pair + a signing step and protected GitHub environment secrets in `release.yml`; a small `STELLAR_HEALTH_FILE` hook in `stellar-demo`; per-platform launcher artifacts to build; launcher UI is a new small surface; first install still requires a manual launcher download from GitHub Releases (documented in `docs/user-manual.md`).
- **Deferred:** delta/patch updates (full artifact is acceptable at demo size), beta/nightly channels, package-manager distribution, auto-purge history beyond one previous version, launcher automatic rollback (user re-downloads bootstrap), and Windows code-signing of the launcher/game binaries (SmartScreen warning documented until a certificate exists).

## Alternatives considered

- **Update-on-start inside the game** — rejected in D1 (self-replacement, attack surface, no recovery path, no pre-flight info).
- **Bevy UI launcher** — rejected: pulls the engine/GPU stack and asset pipeline into a tiny window; slower start and bigger binary; nothing in the launcher needs 3D.
- **Custom update server / CDN** — rejected: GitHub Releases already exists and is the release pipeline; no new infrastructure to secure or pay for.
- **Checksums without signatures** — rejected: authenticated checksums require an authenticated manifest; signature is mandatory.
- **Telemetry/analytics to measure update adoption** — rejected outright per requirements neutrality and D8; adoption can be approximated from release asset download counts (GitHub's own side), which requires nothing in the launcher.
- **Launcher for the web build** — rejected in D9; reload is the only sane update path in a browser.
