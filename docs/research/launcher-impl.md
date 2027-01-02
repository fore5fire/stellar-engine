# Launcher implementation specification

**Status:** implementation design; no launcher code is included here.
**Inputs:** `docs/research/launcher.md` and `docs/adr/0012-launcher-auto-update.md`.

## 1. Scope and reconciliation

Implement the native, stable-channel launcher described by ADR-0012. Where the
research brief and ADR differ, the ADR's decision-grade design is normative for
v1:

- two crates: `stellar-updater` (library) and `stellar-launcher` (binary/UI);
- Ed25519 `latest.json` + `latest.json.sig`, not the brief's minisign format;
- stable releases only, with health-gated game rollback and staged self-update;
- no unsigned/old-release fallback, minisign fallback, dev channel, or web
  launcher in v1.

The brief's useful offline, progress, and cached-manifest behavior is retained
where it does not change this trust model. The first launcher is downloaded
manually from GitHub Releases. A release without a valid signed manifest is
not an update source; checksums from the same unsigned release are not a
fallback.

## 2. Crate layout

```text
crates/stellar-updater/
  Cargo.toml
  src/
    lib.rs          # public updater API and error types
    manifest.rs     # schema validation and semantic-version comparison
    verify.rs       # Ed25519 and SHA-256 verification
    transport.rs    # HTTPS fetch, redirect, size, and timeout policy
    archive.rs      # hardened tar/gzip extraction
    install.rs      # versioned installs, atomic state, cleanup
    update.rs       # check/download/install orchestration and health/rollback
  tests/            # headless fixture-based tests

crates/stellar-launcher/
  Cargo.toml
  src/
    main.rs         # CLI, process lifecycle, and updater invocation
    ui.rs           # thin eframe/egui window
  tests/            # CLI/headless tests; no window or GPU required
```

`stellar-updater` depends only on its updater stack (`serde`, `serde_json`,
`ed25519-dalek`, `sha2`, `ureq` with rustls, `flate2`/`tar`, `semver`,
`thiserror`, and platform directory support). It has no Bevy, engine, physics,
or UI dependency. Public keys and update policy are supplied by the launcher,
so tests can use generated fixture keys. `stellar-launcher` depends on
`stellar-updater` and `eframe`; it does not contain the simulation or game
engine.

The launcher is the only process that writes the install tree. The demo remains
network-free and never performs an update.

## 3. Minimal architecture

```text
GitHub Releases
  latest.json + latest.json.sig + native archives
                         |
                         v
              stellar-updater (headless core)
        verify -> download -> safe extract -> atomic install
                         |
                         v
              state.json / versions/ / staging/
                         |
                         v
              stellar-launcher (eframe UI or CLI)
                         |
                         +--> spawn installed demo
                              with STELLAR_HEALTH_FILE
```

Per-user install root (overridable with `STELLAR_DATA_DIR` for tests):

```text
stellar/
  versions/v0.3.0/stellar-demo(.exe)   # immutable after installation
  versions/v0.2.1/stellar-demo(.exe)   # retained healthy fallback
  staging/<version>-<random>/          # partial download/extraction only
  launcher/pending/                    # verified, not-yet-active launcher
  launcher/previous/                   # retained launcher bootstrap fallback
  state.json                           # current/previous/health pointer state
  cache.json                           # last verified manifest and check time
  saves/                               # stable data; never touched by updates
```

`state.json` contains at least `current`, `previous`, `pending_health`,
`healthy`, and an unhealthy-version/failure count. Saves and settings remain in
the stable per-user data locations, outside version and staging directories.

## 4. GitHub Releases and manifest contract

The stable update entry points are:

```text
https://github.com/fore5fire/stellar-engine/releases/latest/download/latest.json
https://github.com/fore5fire/stellar-engine/releases/latest/download/latest.json.sig
```

The manifest has `manifest_version: 1`, a `vMAJOR.MINOR.PATCH` `tag`,
`channel: "stable"`, `published_at`, and per-platform `assets` and `launcher`
entries for `linux-x86_64`, `windows-x86_64`, and `macos-arm64`. Each entry
contains an HTTPS `url`, archive `sha256`, and archive `size`. Unknown JSON
fields may be tolerated for forward compatibility, but unknown manifest versions
and channels are rejected.

The release workflow must build and package `stellar-launcher` for the same
native targets, generate the manifest from the actual uploaded artifacts, and
sign its exact bytes with an Ed25519 private key stored only in a protected
GitHub environment secret. Publish `latest.json` and `latest.json.sig` with the
archives. The launcher embeds at most two public keys (current and next). Key
rotation must first release a launcher signed by an already-trusted key; a key
introduced only by an unverified update is never trusted.

Release archives must have a defined executable layout. Prefer root entries
`stellar-demo[.exe]` and `stellar-launcher[.exe]`; if existing platform-specific
names are retained, explicitly map those exact names to the canonical installed
name. Never select an archive by globbing or by “first file.”

## 5. Check, verification, and download sequence

1. Read local state and installed version. An auto-check does not block Play.
2. Fetch `latest.json` and `latest.json.sig` over HTTPS. Permit only
   `github.com` and `objects.githubusercontent.com` as redirect targets;
   reject HTTP and every other host.
3. Verify the detached Ed25519 signature over the **exact manifest bytes**
   with an embedded key **before parsing or acting on the manifest**. Missing,
   malformed, unknown-key, or mismatched signatures are hard failures.
4. Validate schema, stable channel/tag, platform entries, URLs, hashes, and
   sizes. Compare semantic versions: only a strictly newer version is offered;
   equal versions are a no-op and automatic downgrades are forbidden.
5. Cache the verified manifest and check time. Minor updates require explicit
   confirmation; patch auto-install requires the user's opt-in and no running
   game.
6. For an approved artifact, create a fresh staging directory and stream the
   download to a `.part` file. Enforce the manifest size limit and abort if the
   transfer exceeds it or stalls.
7. Hash the downloaded archive and require an exact SHA-256 match with the
   signed manifest. On mismatch, delete the partial/staging data and leave the
   current install untouched.
8. Extract only after verification. Reject absolute paths, `..`, symlinks,
   hardlinks, device files, unexpected entries, and excessive extracted size.
   Extract into staging, set executable permissions where needed, fsync, then
   rename the completed version directory into `versions/<version>/`.

The v1 manifest hashes the archive, not a separate extracted executable. A
post-extraction binary-hash check requires adding an explicit binary hash to the
manifest schema; it must not be claimed without that field.

## 6. Atomic swap, health gate, and rollback

After the new version directory is complete, atomically replace `state.json`
using write-temp -> fsync -> rename in the same directory (and the equivalent
Windows replace/write-through operation). The new state is:

```text
previous = old current
current  = new version
pending_health = new version
healthy = false/unknown
```

A crash before the rename leaves the old pointer intact; a crash after it leaves
a complete new version with a pending health check. Startup removes stale
staging directories and resumes the health state machine rather than executing
a partial download.

Launch the selected demo by absolute path with `STELLAR_HEALTH_FILE`. The demo
writes that file after its first rendered frame. If the child exits non-zero
before health, or no health file appears within 60 seconds while it remains
alive, stop the child and atomically point `current` back to a retained,
previously verified and healthy version. Mark the failed version unhealthy.
Two consecutive failures of one version block automatic retry until explicit
user confirmation. If no healthy fallback exists, do not substitute an
unverified or older install.

Manual rollback is a pointer flip to a retained healthy version, never a fresh
download or silent downgrade. The former current version becomes the fallback so
rollback is reversible. Older directories are pruned only after the current
version is confirmed healthy. Update and rollback never modify saves.

Self-update uses the same manifest verification and archive checks, but stages
the new launcher in `launcher/pending/`; it never overwrites a running
executable. A next-start `--apply-pending` step applies it only after the old
launcher process has exited, using the platform-specific safe rename. Automatic
launcher rollback is deferred; the previous/bootstrap launcher remains
available for manual recovery.

## 7. Launcher behavior and offline operation

The thin UI exposes current versions, Play, Check for updates, Update now, an
auto-update checkbox, status/error text, and rollback when a healthy fallback
exists. Headless CLI parity includes `--check`, `--install`, `--rollback`,
`--play`, `--apply-pending`, and `--version`.

A verified installed game remains playable offline. A failed check is a
non-blocking status (“offline — playing vX.Y.Z”), and a verified cached manifest
may be displayed but cannot make an unverified artifact installable. Without an
installed version, offline first install is a clear error with Retry and the
releases page. There is no background daemon, telemetry, account, or forced
update. Web/WASM builds have no launcher; the host delivers updates and the user
refreshes the page.

## 8. Tests

All core tests are headless and use generated fixture keys, in-memory/mock
transport, fixture archives, and temporary install directories—no real network,
window, or GPU.

Required `cargo test -p stellar-updater` coverage:

- `valid_manifest_verifies`, `tampered_manifest_rejected`,
  `wrong_key_rejected`, `missing_sig_rejected`, and malformed signature/schema
  cases;
- URL/redirect allowlist, `semver_compare_no_downgrade`, and
  `prerelease_and_nonstable_ignored`;
- `checksum_mismatch_aborts_without_touching_install`, oversize download abort,
  and partial-file cleanup;
- tar traversal, absolute paths, symlinks/hardlinks, device files, extra files,
  and extracted-size-limit rejection;
- `atomic_pointer_survives_torn_write`, crash before/after pointer rename,
  and `staging_cleaned_on_startup`;
- `failed_health_rolls_back_to_previous`, healthy-target enforcement,
  `double_failure_blocks_auto_retry`, missing/corrupt current install fallback,
  and reversible manual rollback;
- `offline_launch_uses_installed_version`, cached-manifest display, and
  no-install offline error;
- `self_update_staged_not_in_place` and pending-self-update application only
  after process exit.

CI also checks `stellar-launcher` without running its UI. Before enabling
auto-update, smoke-test a signed test release on Linux, Windows, and macOS-arm64:
install, update, deliberate broken-build health rollback, manual rollback, offline
play, and staged self-update into a temporary data directory.

## 9. Implementation order

1. Add the updater library and fixture tests; then the thin launcher/CLI.
2. Extend the release workflow with launcher archives, manifest generation, and
   Ed25519 signing; document manual bootstrap and key rotation.
3. Add the demo health-file hook and exercise the full install/update/rollback
   state machine on all three native targets.
4. Enable auto-update only after the signed end-to-end smoke tests pass.
