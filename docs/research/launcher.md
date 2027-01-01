# Research brief: Game launcher with auto-update

**Status:** Research brief / design specification. **No engine code.**
Audience: implementer of the `launcher with auto update` item in
`requirements.md:42`.
**Inputs read:** `.github/workflows/release.yml`, `docs/releases.md`,
`Cargo.toml`, `crates/stellar-demo/{Cargo.toml,src/main.rs,src/save.rs}`,
`.github/workflows/ci.yml`, `git remote -v` (`fore5fire/stellar-engine`).

> **Gap this spec must close:** `release.yml` today uploads bare
> `*.tar.gz` artifacts — **no checksums, no signatures, no manifest**.
> A launcher that downloads from those releases is only as trustworthy
> as the release itself. §4 and §9 specify the signing/checksum work
> that must land in `release.yml` *before* auto-update is enabled.

## 0. Recommendation (TL;DR)

1. **Separate Rust crate `crates/stellar-launcher` (binary
   `stellar-launcher`), with a Bevy-free, headless-testable updater
   core library and a thin `eframe`/`egui` UI on top. Not Bevy UI.**
   Bevy drags in the whole `wgpu`/3D stack (workspace `bevy` with
   `3d`, `ui`, `default_font`, …) for a one-window menu, and its
   `Update` loop is the wrong shape for blocking HTTP, tar extraction,
   and process replacement. `eframe` is the official `egui` framework,
   native on Linux/macOS/Windows (and Wasm, unused here) [1]. The
   updater core must be testable without a window, exactly as
   `stellar-physics` is headless today.
2. **Two independently versioned artifacts, one channel: GitHub
   Releases of `fore5fire/stellar-engine`.** The launcher updates the
   *game* (`stellar-demo`) and *itself*
   (`stellar-launcher`) from the same release, but never replaces a
   running binary: installs go into versioned directories and a
   `current.json` pointer is flipped atomically (§5). The first
   launcher is a manual download; every later one self-updates.
3. **Verify before install, always: SHA-256 *and* a minisign
   (Ed25519, prehashed `ED`) signature checked against a public key
   embedded in the launcher binary.** A checksum fetched from the
   same release as the artifact proves integrity only, not
   authenticity (§9 — the security trap). Signature verification
   happens on the downloaded archive, before extraction.
4. **Versioned installs + retained previous version = rollback.**
   Keep current + previous game and launcher versions; rollback is a
   pointer flip, never a re-download. Saves live in a stable
   `data/` directory outside `versions/`, because the demo writes
   `saves/quicksave.json` relative to its working directory
   (`save.rs:37`) — the launcher sets the game's CWD there.
5. **Offline is a first-class state, not an error.** Play the
   installed version without blocking; show last-checked time; cache
   the last manifest. No installed version + offline = clear error,
   not a hang.
6. **`v0.x.y` policy:** patch updates may auto-apply (if enabled);
   minor updates (which pre-1.0 may break saves/UX per SemVer) require
   explicit user consent; never silently downgrade except via an
   explicit rollback to a retained version. Web (WASM) builds have
   **no launcher** — reload is the update mechanism.

## 1. What exists today (constraints)

| Fact | Source |
|---|---|
| Release trigger: push of `v*` tag (or `workflow_dispatch` with a tag) | `release.yml:9-21` |
| Native matrix: `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`, `aarch64-apple-darwin` — **no x86_64 macOS, no ARM Linux/Windows** | `release.yml:25-38` |
| Web: `wasm32-unknown-unknown` via `wasm-bindgen`, `stellar-demo-web.tar.gz` | `release.yml:62-90` |
| Publish: `softprops/action-gh-release@v2`, `files: artifacts/*.tar.gz`, generated notes | `release.yml:104-113` |
| Versioning: `v0.x.y`, minor = features, patch = fixes; never force-push a tag; fix = new patch release | `docs/releases.md` |
| All crates at version `0.1.0`; demo is the only binary | `crates/*/Cargo.toml` |
| Saves: `saves/quicksave.json` relative to CWD | `crates/stellar-demo/src/save.rs:37` |
| CI: physics/engine tests + `cargo check -p stellar-demo` (native + wasm); no launcher job | `ci.yml` |

Implications: the launcher must work against the **current** asset
naming (`stellar-demo-{linux,windows,macos}-{x86_64,arm64}.tar.gz`,
`stellar-demo-web.tar.gz`) and accept the new launcher/manifest assets
§4 adds. It must not assume a server of its own — GitHub Releases is
the only distribution channel that exists.

## 2. Architecture: separate binary, not Bevy UI, not Tauri

### 2.1 Decision

New workspace member `crates/stellar-launcher`:

```text
crates/stellar-launcher/
  Cargo.toml            # bin + lib; deps: eframe/egui, reqwest (blocking),
                        # flate2 + tar, sha2, rust-minisign-verify,
                        # semver, serde/serde_json, dirs
  src/lib.rs            # updater core: manifest, download, verify,
                        # install, pointer flip, rollback, channels
  src/main.rs           # eframe app + CLI (--check/--install/--rollback/--play)
  src/ui.rs             # one-window egui UI (thin)
  tests/                # core tests vs fixture keypair + local file fixtures
```

Rejected alternatives:

- **Bevy UI launcher** (reuse the demo's stack): pays the full
  `bevy` + `wgpu` startup for a menu, couples launcher liveness to the
  game renderer, and makes headless updater testing awkward. The
  launcher must be able to run while no GPU context is wanted, and to
  outlive/replace the game process.
- **Tauri + `tauri-plugin-updater`:** its updater model is a good
  reference (signature verification "cannot be disabled" [2]), but it
  adds a webview runtime (WebKitGTK/WebView2), a JS frontend, and
  installer bundles (AppImage/MSI/NSIS) — all machinery that fights
  the versioned-directory + pointer-flip install this spec wants,
  and none of it exists in the repo. No Node toolchain is in play.
- **Hand-rolled `winit` + `glow`:** saves one dependency but
  re-implements text, buttons, progress bars, and theme for no gain.
- **`self_update` crate as the whole updater:** its GitHub backend
  already verifies a release-published `sha256:` asset digest and an
  optional `SHA256SUMS` entry before installing [3, 4] — useful
  reference semantics, and acceptable as a dependency for the
  *download* step. But it does not verify minisign signatures, does
  not do versioned installs with a previous-version pointer, and its
  in-place self-replace is exactly the Windows running-executable
  problem §5 avoids. **Decision: custom core, `self_update` only as
  prior art / optional download helper; signatures and pointer logic
  are ours and unit-tested.**

### 2.2 Why a separate process at all

The launcher is the only process that may (a) talk to the network,
(b) write into `versions/`, and (c) spawn the game. Keeping those out
of `stellar-demo` means the game binary stays a pure game (its
`--screenshot`/`--bench` headless modes stay network-free), a broken
game update never breaks the launcher, and a broken launcher update
never breaks the installed game.

### 2.3 Self-update model

- The launcher and game are **separate artifacts with independent
  versions**, both shipped in every release. On startup the launcher
  checks both (throttled, §7).
- **Game updates are applied first** (user-visible progress), then
  the game is launched.
- **Launcher updates are staged, not applied in place.** The new
  launcher is verified and installed into
  `versions/launcher/<ver>/`; a pending flag is recorded. The running
  launcher exits normally; on the *next* launch, the versioned path
  (or the `current-launcher` pointer, §5) picks up the new binary.
  The running executable is therefore never overwritten — the one
  operation Windows forbids for a running `.exe`.
- **Bootstrap:** the very first launcher is downloaded manually from
  a GitHub release (documented in `docs/releases.md` / README). From
  then on it self-updates. This chicken-and-egg is unavoidable and
  must be documented; the manual step is also the trust anchor (the
  user fetches the pubkey-pinned binary from `github.com` over TLS).
- **Key rotation:** embed **two** public keys (current + next) during
  a rotation window; the manifest is accepted if signed by either.
  Never rotate by shipping a launcher that only trusts a key that
  has never appeared in a released binary.

## 3. Launcher UI (minimal)

One window, no accounts, no telemetry, no mod system. Layout:

1. **Header:** Stellar wordmark, installed game version, launcher
   version.
2. **Status line:** `Up to date` / `v0.3.0 available` / `Offline —
   last checked 12:04` / error banner (red, persistent until
   dismissed).
3. **Primary action:** `Play` (enabled whenever a verified game
   version is installed). Disabled state shows *why* (no install,
   update in progress).
4. **Update controls:** `Check for updates` (manual), `Update now`
   when an update is pending, progress bar + bytes during download,
   `Cancel`. Patch updates auto-apply when "Auto-update (patches)"
   is on; minor updates always prompt first (§8).
5. **Rollback:** `Roll back to v<previous>` — only when a previous
   version is retained (§6). Confirm dialog naming the target.
6. **Release notes:** collapsible, from the GitHub release body
   (generated notes exist already via `generate_release_notes`).
7. **Settings (one panel):** channel (`stable` / `dev`), auto-check
   on launch, auto-update patches, install directory (read-only
   display + `Change…` which re-points the whole `versions/` tree;
   requires a restart).
8. **First-run:** no game installed → `Download v<latest>` button,
   then Play.

CLI parity (headless, CI-testable, no GUI): `--check`,
`--install`, `--rollback`, `--play`, `--version`, `--no-gui`.
`--install` must refuse to run while a game process launched by the
launcher is still running (track child PID; §5).

## 4. Update channel: GitHub Releases

### 4.1 Endpoints

- **Stable channel:** `GET /repos/fore5fire/stellar-engine/releases/latest`
  — GitHub defines this as the most recent non-prerelease,
  non-draft release [5]. No token needed for a public repo; send
  `Accept: application/vnd.github+json` and a `User-Agent`.
- **Dev channel:** `GET /repos/fore5fire/stellar-engine/releases`
  (list) and take the first non-draft, allowing `prerelease: true`
  tags (`v0.4.0-dev.1`). Dev is opt-in only.
- **Assets:** download via each asset's `browser_download_url`
  (GitHub redirects to the asset host; the client must accept both
  `200` and `302` [6]). HTTPS only; allow only `github.com` and
  `*.githubusercontent.com` redirect targets.
- **Asset selection:** by exact asset name from the platform table
  (§7), never by globbing "first `.tar.gz`".

### 4.2 Manifest (new release artifact)

`release.yml` must generate and sign, in the `publish` job:

```text
stellar-manifest.json          # signed, see below
stellar-manifest.json.minisig  # minisign detached signature
SHA256SUMS                     # one "sha256  filename" line per asset
<asset>.tar.gz                 # existing game artifacts
<asset>.tar.gz.minisig         # new: one signature per artifact
stellar-launcher-<platform>.tar.gz(.minisig)   # new: launcher artifacts
```

Manifest schema (versioned, `schema: 1`):

```json
{
  "schema": 1,
  "version": "v0.3.0",
  "published_at": "2026-01-15T00:00:00Z",
  "channel": "stable",
  "notes_url": "https://github.com/fore5fire/stellar-engine/releases/tag/v0.3.0",
  "platforms": {
    "linux-x86_64":   { "game": "stellar-demo-linux-x86_64.tar.gz",
                        "launcher": "stellar-launcher-linux-x86_64.tar.gz",
                        "sha256": { "game": "...", "launcher": "..." } },
    "windows-x86_64": { "...": "..." },
    "macos-arm64":    { "...": "..." }
  }
}
```

Rules:

- The launcher **prefers** the manifest; if the manifest asset is
  absent (old releases) it falls back to parsing the release's
  `assets[]` array directly, using each asset's `digest`
  (`sha256:<hex>`, published by GitHub) for checksum purposes [3, 4].
  Signature verification is **not** optional in the fallback — a
  release without `.minisig` files is treated as unverifiable and
  the update is refused (see §9).
- The manifest itself is signed (`stellar-manifest.json.minisig`);
  the launcher verifies the manifest signature *first*, then uses
  its SHA-256s to verify artifacts. This closes the hole where a
  tampered manifest points at a tampered artifact with a matching
  (tampered) checksum.
- `release.yml` change required: build `stellar-launcher` in the
  existing `build-native` matrix (same three targets), generate
  `SHA256SUMS` + `stellar-manifest.json`, sign every asset + the
  manifest with `minisign -S` using a CI secret
  (`MINISIGN_PRIVATE_KEY`), and widen the publish glob from
  `artifacts/*.tar.gz` to `artifacts/*`. Signing key: see §9.

## 5. Download, verify, atomic swap

### 5.1 Layout

Per-user install root (via `dirs`, overridable; portable mode if a
`portable` marker file sits next to the launcher):

```text
<install-root>/
  current.json            # atomic pointer (see below)
  state.json              # last check, cached manifest, bad-version denylist
  config.toml             # channel, auto-update prefs
  data/                   # game CWD: saves/quicksave.json lives here
  downloads/              # transient .part files only
  versions/
    game/<ver>/stellar-demo[.exe]
    launcher/<ver>/stellar-launcher[.exe]
```

### 5.2 Install root and pointer

- `current.json` is the **only** mutable install state that matters:

  ```json
  { "game_version": "v0.3.0", "game_path": "versions/game/v0.3.0/stellar-demo",
    "launcher_version": "v0.3.0",
    "previous": { "game_version": "v0.2.0", "game_path": "..." } }
  ```

- **Atomic swap:** install the new binary into its fresh versioned
  directory, `fsync` the file, then write `current.json.tmp` and
  rename it over `current.json` (same filesystem → atomic on POSIX;
  on Windows use `MoveFileEx(MOVEFILE_REPLACE_EXISTING |
  MOVEFILE_WRITE_THROUGH)` [7], which `std::fs::rename` maps to, but
  call it explicitly if portability testing shows otherwise). A
  crash before the rename leaves the old pointer — and the old game
  — fully intact; orphaned `versions/*/.staging-*` dirs are cleaned
  on next launch. Because the binary itself is never overwritten in
  place, the Windows "cannot replace a running executable" lock
  never arises: the running game/launcher keeps its versioned path
  until it exits.
- The launcher records the child PID it spawned; `--install` and
  the UI's Update button refuse while that child is alive.

### 5.3 Download + verification pipeline (per artifact)

1. Stream to `downloads/<asset>.part` (progress events to UI;
   no resume in v1 — GitHub asset redirects are not a stable
   Range contract; a failed download restarts cleanly).
2. `fsync`, then **verify the archive**, in this order:
   a. **Signature first:** minisign prehashed `ED` verification
      (`rust-minisign-verify` / `rust-minisign` [8]) of the archive
      against the embedded public key(s). Reject legacy pure-`Ed`
      signatures — accepting only `ED` matches what `cargo-binstall`
      and other Rust updaters accept [9].
   b. **Then SHA-256** against the signed manifest (or the API
      `digest` in fallback mode). Both must pass; either failing
      aborts and deletes the `.part` file.
3. Only then extract (`tar`/`flate2`) into
   `versions/<kind>/.staging-<ver>/`, set `+x` on Unix, then
   rename the staging dir into place.
4. Update `current.json` atomically (§5.2). Record the new version
   in `state.json`; retain the previous version (§6).

**Never** execute a downloaded file before steps 2a–2b complete —
not even a `--version` smoke test. (A `--screenshot` smoke test of
the *installed* game after the pointer flip is allowed and useful;
see §6.)

## 6. Rollback

- **Retention:** current + previous version of each kind
  (`game`, `launcher`). Older versioned dirs are pruned only after
  a successful Play of the current version (so a prune never
  removes the fallback for a just-installed, untested build).
- **Manual rollback:** UI button or `--rollback`. Flip `current.json`
  back to `previous` (pointer write only — the binary is already
  verified and on disk), then the old version becomes current and
  the just-rolled-back version becomes `previous` (rollback is
  reversible).
- **Automatic fallback:** if `current.json` points at a missing or
  non-executable binary at launch, fall back to `previous` and
  surface a banner. This covers a corrupted install without any
  download.
- **No silent downgrade:** the updater only installs versions
  strictly greater than current (SemVer compare on the tag with the
  leading `v` stripped). Rollback is the sole exception, and it is
  always an explicit user/CLI action to a *retained* version —
  never a fresh download of an older release.
- **Bad-update denylist:** if a version fails verification or the
  game exits immediately after first launch, record it in
  `state.json`; the checker will not offer it again until a newer
  tag exists. (Immediate-exit detection is heuristic — use it only
  to suppress re-offering, never to auto-rollback silently.)

## 7. Platform handling

| Platform | Target (today) | Asset | Notes |
|---|---|---|---|
| Linux | `x86_64-unknown-linux-gnu` | `stellar-demo-linux-x86_64.tar.gz` | `chmod +x`; `eframe`/`wgpu` needs the same X11/Wayland libs CI installs (`libwayland-dev`, `libxkbcommon-dev`, …). Bare binary, no `.deb`/AppImage in v1 — the launcher *is* the distributor, and an AppImage would defeat versioned-dir swapping. |
| Windows | `x86_64-pc-windows-msvc` | `stellar-demo-windows-x86_64.tar.gz` (contains `.exe`) | Per-user `%LOCALAPPDATA%\stellar` only — no admin, no registry. Unsigned binaries trigger SmartScreen on first run; document it, do not sign with an EV cert in v1. Pointer flip via `MoveFileEx` (§5.2). |
| macOS | `aarch64-apple-darwin` only | `stellar-demo-macos-arm64.tar.gz` | **Intel Macs unsupported** until the matrix gains `x86_64-apple-darwin`; the launcher must say so, not offer a download that cannot run. Bare binary (no `.app` bundle in v1): on install, strip `com.apple.quarantine` from the installed binary so Gatekeeper does not block it — a deliberate, documented trade-off. Code signing/notarization is a v2 item. |
| Web / WASM | `wasm32-unknown-unknown` | `stellar-demo-web.tar.gz` | **No launcher.** The web build is a static bundle served over HTTP; "update" = reload. Do **not** add a service worker that caches the bundle (it would pin users to stale builds); rely on HTTP cache headers and a `Cache-Control: no-cache` on `index.html`. |

Future targets (`aarch64-unknown-linux-gnu`, `x86_64-apple-darwin`,
`aarch64-pc-windows-msvc`) are pure data: add a matrix row in
`release.yml`, one entry in the manifest platform table, one row in
the launcher's platform table. Asset naming is a contract:
`stellar-{demo,launcher}-{linux,windows,macos}-{x86_64,aarch64}.tar.gz`.

## 8. Versioning policy (`v0.x.y`)

Follows `docs/releases.md`, which already matches pre-1.0 SemVer
(minor may change behaviour; patch is fixes only) [10]:

- **Source of truth:** the git tag `vX.Y.Z`. All crate `version`
  fields are bumped to match in the release commit (today all
  crates are `0.1.0`); the launcher reads its own version from
  `option_env!("STELLAR_RELEASE_VERSION")` (set from the tag by the
  workflow) with `CARGO_PKG_VERSION` as fallback.
- **Patch (`v0.2.0 → v0.2.1`):** auto-apply when the user enabled
  "auto-update (patches)". Safe: no intentional breakage.
- **Minor (`v0.2.x → v0.3.0`):** always prompt, even with
  auto-update on. Pre-1.0 minors may change save format or controls;
  the release notes must be shown before install.
- **Prerelease/dev tags** (`v0.4.0-dev.1`): only on the `dev`
  channel, only after explicit opt-in; never offered on `stable`
  (the `/releases/latest` endpoint already excludes prereleases
  [5]).
- **Never** force-push a release tag (existing policy); a bad
  release is superseded by a new patch tag, and the launcher's
  denylist (§6) stops re-offering the bad one. The launcher must
  not treat a re-published asset under an existing tag as an
  update — version equality means "current".

## 9. Offline behaviour

- **Check throttling:** auto-check at most once per hour on launch;
  manual "Check" bypasses the throttle. Network timeouts: 5 s
  connect, 30 s total for the API call; downloads: no total timeout,
  but a stalled transfer (no bytes for 60 s) aborts.
- **Cached state:** `state.json` keeps the last successfully
  fetched manifest + `last_checked_at`. Offline, the launcher
  compares installed vs. cached manifest and reports
  "Offline — using v<installed>, last checked <time>". It **never
  blocks Play** on a failed check.
- **No install + offline:** error banner with `Retry` and a link to
  the releases page. No partial download state is ever presented as
  playable.
- **Failed download mid-install:** `.part` file deleted, `current.json`
  untouched, old version still playable. Retry is a fresh download.
- **Background checks** (periodic polling while the launcher is
  open): out of scope for v1; check-on-launch + manual check only.

## 10. The security trap

> **A checksum from the same place as the artifact proves nothing
> about who built it.** If an attacker gains write access to the
> release (compromised `GITHUB_TOKEN`, a hijacked CI run, a
> malicious contributor), they can replace `stellar-demo-*.tar.gz`
> *and* `SHA256SUMS` together — and every checksum-only updater
> (including `self_update`'s digest check [3, 4]) happily installs
> the forgery. TLS only proves the file came from `github.com`, not
> that it came from *you*.

The only root of trust is a **signing key that never appears in the
release**: a minisign private key held offline (or in a CI secret
with environment protection, never in the repo), whose public
half is embedded in the launcher binary. The launcher verifies the
signature **before** extraction or execution (§5.3). This is the
same model Tauri's updater uses — "needs a signature to verify that
the update is from a trusted source. This cannot be disabled" [2] —
and the reason §4 makes `.minisig` files mandatory rather than
best-effort. Companion traps, all handled above:

- Verifying after extraction / running the binary to "check it
  works" first (§5.3 rule).
- A mutable manifest: signing the manifest itself (§4.2), not just
  the artifacts.
- Launcher self-update trusting a key embedded in the *old*
  launcher: rotation embeds two keys (§2.3); a compromised key
  means a manual re-bootstrap, which is why the key stays offline.
- Downgrade attacks: no silent downgrades (§6); rollback only to
  retained, previously verified versions.
- Windows/macOS OS-level trust is separate: unsigned binaries get
  SmartScreen/Gatekeeper friction (§7) — annoying, but not a
  substitute for the minisign check, and not a reason to skip it.

## 11. Implementation checklist (for the implementer)

1. `crates/stellar-launcher` lib + bin; updater core first, UI
   second. Unit tests: manifest parse, SemVer compare, checksum
   mismatch abort, signature accept/reject (fixture keypair),
   pointer-flip crash-safety, rollback, offline cache, denylist.
2. `release.yml`: build launcher in `build-native`; generate
   `SHA256SUMS` + `stellar-manifest.json`; sign all artifacts +
   manifest with `MINISIGN_PRIVATE_KEY` secret; publish `artifacts/*`.
3. `ci.yml`: `cargo check -p stellar-launcher` + `cargo test -p
   stellar-launcher` (headless — core tests must not need a window
   or GPU).
4. Docs: update `docs/releases.md` (launcher is now a release
   artifact; manual first-install step; key rotation procedure) and
   tick `requirements.md:42` only when a signed release has been
   smoke-tested end-to-end (install → update → rollback → offline
   play) on Linux, Windows, and macOS-arm64.

## Sources

1. `eframe` — the official `egui` framework, native on Linux/Mac/
   Windows. https://docs.rs/eframe/latest
2. Tauri Updater — signature verification required, cannot be
   disabled; update manifest format. https://v2.tauri.app/plugin/updater/
3. `self_update` (GitHub backend) — verifies release-published
   `sha256:` digest and `SHA256SUMS` before installing.
   https://github.com/jaemk/self_update
4. `self_update::backends::github::UpdateBuilder` docs.
   https://docs.rs/self_update/latest/self_update/backends/github/struct.UpdateBuilder.html
5. GitHub REST: releases — `/releases/latest` = most recent
   non-prerelease, non-draft. https://docs.github.com/en/rest/releases/releases
6. GitHub REST: release assets — download via `browser_download_url`;
   clients handle `200`/`302`.
   https://docs.github.com/en/rest/releases/assets
7. Microsoft Learn: `MoveFileExW` — `MOVEFILE_REPLACE_EXISTING`,
   `MOVEFILE_WRITE_THROUGH`. https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-movefileexw
8. `rust-minisign` / `rust-minisign-verify` — Minisign (Ed25519)
   signature verification in Rust.
   https://github.com/jedisct1/rust-minisign/ ,
   https://github.com/jedisct1/rust-minisign-verify/
9. Minisign prehashed `ED` variant as the interop standard
   (required by `cargo-binstall`; legacy `Ed` rejected).
   https://rtb.phpboyscout.uk/how-to/secure-releases/
10. Semantic Versioning 2.0.0 (pre-1.0: minor may break).
    https://semver.org/
