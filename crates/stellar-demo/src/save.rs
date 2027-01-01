//! Quicksave / quickload (F5 / F9) via the engine snapshot envelope.
//!
//! Format: the versioned JSON envelope from `stellar_engine::snapshot`
//! (`{ "format": "stellar-snapshot", "version": 1, "engine": {...},
//! "sections": { "demo": {...} } }`), written atomically by
//! `Snapshot::save` (temp file + `sync_all` + rename) to
//! `saves/quicksave.json` relative to the working directory. The
//! engine payload carries the authoritative `PhysicsWorld` (including
//! contact/attachment state), `StepConfig`, and the accumulator /
//! warp / pause `SimState`; the demo section carries [`ShipControl`]
//! state (attitude, HUD/orbit toggles, mouse capture, spawn
//! checkpoint). Render state (`Transform`, `FrameOrigin`) is never
//! saved. `external_accel` is zeroed on load by the engine, and
//! saving is only attempted at a substep boundary (the previous
//! frame's `step_physics` consumed it), which `Snapshot::save`
//! re-validates.
//!
//! Corrupt, missing, or wrong-version saves are typed
//! [`SnapshotError`]s surfaced as HUD messages — load never panics
//! and never partially replaces live state: the world, `SimConfig`,
//! and `ShipControl` are swapped only after the whole file (including
//! the demo section decode) has validated.

use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use stellar_engine::physics::Vec3d;
use stellar_engine::render::PhysicsState;
use stellar_engine::snapshot::{SimState, Snapshot, SnapshotError, SnapshotSection, write_atomic};

use crate::perf_harness::BenchConfig;
use crate::{ShipControl, SimConfig};

/// Quicksave path, relative to the process working directory.
pub const QUICKSAVE_PATH: &str = "saves/quicksave.json";
/// Demo snapshot-section version (bump on payload shape changes).
pub const DEMO_SECTION_VERSION: u32 = 1;

/// Serialise a `Vec3d` as a JSON array of three finite numbers.
fn vec3d_to_json(v: Vec3d) -> Value {
    json!([v.x, v.y, v.z])
}

/// Parse a `Vec3d` from a JSON array of three finite numbers.
fn vec3d_from_json(data: &Value, field: &str) -> Result<Vec3d, SnapshotError> {
    let Some(arr) = data.get(field).and_then(Value::as_array) else {
        return Err(SnapshotError::section("demo", format!("missing {field}")));
    };
    if arr.len() != 3 {
        return Err(SnapshotError::section(
            "demo",
            format!("{field} must have 3 components"),
        ));
    }
    let mut components = [0.0; 3];
    for (i, item) in arr.iter().enumerate() {
        let Some(value) = item.as_f64() else {
            return Err(SnapshotError::section(
                "demo",
                format!("{field}[{i}] is not a number"),
            ));
        };
        if !value.is_finite() {
            return Err(SnapshotError::section(
                "demo",
                format!("{field}[{i}] is not finite"),
            ));
        }
        components[i] = value;
    }
    Ok(Vec3d::new(components[0], components[1], components[2]))
}

fn bool_field(data: &Value, field: &str) -> Result<bool, SnapshotError> {
    data.get(field)
        .and_then(Value::as_bool)
        .ok_or_else(|| SnapshotError::section("demo", format!("missing {field}")))
}

/// The demo's snapshot section: ship-control state only. Engine state
/// (world, step config, warp/pause/accumulator) lives in the engine
/// payload, so this section never duplicates physics state.
impl SnapshotSection for ShipControl {
    fn name(&self) -> &'static str {
        "demo"
    }

    fn version(&self) -> u32 {
        DEMO_SECTION_VERSION
    }

    fn encode(&self) -> Result<Value, SnapshotError> {
        Ok(json!({
            "orientation": [self.orientation.x, self.orientation.y, self.orientation.z, self.orientation.w],
            "show_hud": self.show_hud,
            "show_orbit": self.show_orbit,
            "mouse_captured": self.mouse_captured,
            "spawn_position": vec3d_to_json(self.spawn_position),
            "spawn_velocity": vec3d_to_json(self.spawn_velocity),
        }))
    }

    fn decode(&mut self, data: &Value, version: u32) -> Result<(), SnapshotError> {
        if version != DEMO_SECTION_VERSION {
            return Err(SnapshotError::section(
                self.name(),
                format!("unsupported demo section version {version}"),
            ));
        }
        // Validate everything into locals first; only then assign, so
        // a bad field never leaves half-restored control state.
        let Some(arr) = data.get("orientation").and_then(Value::as_array) else {
            return Err(SnapshotError::section("demo", "missing orientation"));
        };
        if arr.len() != 4 {
            return Err(SnapshotError::section(
                "demo",
                "orientation must have 4 components",
            ));
        }
        let mut components = [0.0f32; 4];
        for (i, item) in arr.iter().enumerate() {
            let Some(value) = item.as_f64() else {
                return Err(SnapshotError::section(
                    "demo",
                    format!("orientation[{i}] is not a number"),
                ));
            };
            if !value.is_finite() {
                return Err(SnapshotError::section(
                    "demo",
                    format!("orientation[{i}] is not finite"),
                ));
            }
            components[i] = value as f32;
        }
        if components.iter().map(|c| c * c).sum::<f32>() <= 0.0 {
            return Err(SnapshotError::section(
                "demo",
                "orientation must be a non-zero quaternion",
            ));
        }
        let orientation =
            Quat::from_xyzw(components[0], components[1], components[2], components[3]).normalize();
        let show_hud = bool_field(data, "show_hud")?;
        let show_orbit = bool_field(data, "show_orbit")?;
        let mouse_captured = bool_field(data, "mouse_captured")?;
        let spawn_position = vec3d_from_json(data, "spawn_position")?;
        let spawn_velocity = vec3d_from_json(data, "spawn_velocity")?;

        self.orientation = orientation;
        self.show_hud = show_hud;
        self.show_orbit = show_orbit;
        self.mouse_captured = mouse_captured;
        self.spawn_position = spawn_position;
        self.spawn_velocity = spawn_velocity;
        Ok(())
    }
}

/// F5: capture the current state and atomically write the quicksave.
/// Delegates to [`SaveManager::save_slot`] for slot 0, so the
/// quicksave also gets a `.prev` backup and an `index.json` entry.
/// Creates `saves/` on first use; I/O failures are returned, not
/// panicked on.
pub fn quicksave(
    state: &PhysicsState,
    config: &SimConfig,
    control: &ShipControl,
) -> Result<(), SnapshotError> {
    SaveManager::new(Path::new("saves"))
        .save_slot(0, state, config, control)
        .map(|_| ())
}

/// F9: load the quicksave and swap it into the live simulation.
/// Delegates to [`SaveManager::load_slot`] for slot 0. On any error
/// the running state is left completely untouched; a corrupt
/// primary falls back to `quicksave.json.prev` (never to an
/// autosave or manual slot).
pub fn quickload(
    state: &mut PhysicsState,
    config: &mut SimConfig,
    control: &mut ShipControl,
) -> Result<(), SnapshotError> {
    SaveManager::new(Path::new("saves"))
        .load_slot(0, state, config, control)
        .map(|_| ())
}

fn set_message(control: &mut ShipControl, message: impl Into<String>, seconds: f32) {
    control.message = message.into();
    control.message_time = seconds;
}

/// F5/F9 key handler. `--bench` owns warp/pause state, so quicksave
/// is skipped during a bench run rather than perturbing it.
pub fn handle_quicksave(
    keys: Res<ButtonInput<KeyCode>>,
    mut state: ResMut<PhysicsState>,
    mut config: ResMut<SimConfig>,
    mut control: ResMut<ShipControl>,
    bench: Res<BenchConfig>,
) {
    if bench.active {
        return;
    }
    if keys.just_pressed(KeyCode::F5) {
        match quicksave(&state, &config, &control) {
            Ok(()) => set_message(&mut control, "Quicksaved", 3.0),
            Err(err) => set_message(&mut control, format!("Quicksave failed: {err}"), 5.0),
        }
    }
    if keys.just_pressed(KeyCode::F9) {
        match quickload(&mut state, &mut config, &mut control) {
            Ok(()) => set_message(&mut control, "Quicksave loaded", 3.0),
            Err(SnapshotError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {
                set_message(&mut control, "No quicksave found (F5 to save)", 5.0)
            }
            Err(err) => set_message(&mut control, format!("Quicksave load failed: {err}"), 5.0),
        }
    }
}

// ---------------------------------------------------------------------------
// Save slots (docs/research/save-slots.md §2, §3, §6)
// ---------------------------------------------------------------------------
//
// [`SaveManager`] layers slot selection, a metadata index, and the
// autosave ring on top of the ADR-0007 codec. Every slot file is a
// plain `stellar-snapshot` envelope written with the codec's atomic
// `Snapshot::save_to` / `write_atomic` paths — this module never
// implements its own rename. Slot classes are disjoint by
// construction: `autosave()` only ever writes `autosave-*` files,
// and `save_slot` refuses autosave numbers.
//
// Slot numbering for the numeric API:
//   0      -> quicksave (`quicksave.json`)
//   1..=9  -> manual slots (`manual-01.json` .. `manual-09.json`)
//   10..=13 -> autosave ring (`autosave-00.json` .. `autosave-03.json`)
// `save_slot` accepts 0..=9 only; `load_slot` / `delete_slot` accept
// 0..=13. The typed [`SlotId`] API covers all of them.
//
// Safety order on every save (spec §6.2): capture and validate the
// snapshot fully in memory first (a failed capture touches no file),
// retire any existing destination to `<name>.json.prev`, atomically
// write the new file, re-parse what landed, and only then update
// `index.json` atomically. A failed write restores the `.prev`
// file, so a bad write can never overwrite a good save.

/// Number of manual slots (`manual-01` .. `manual-09`).
pub const MANUAL_SLOT_COUNT: usize = 9;
/// Number of entries in the autosave ring (`autosave-00` .. `-03`).
pub const AUTOSAVE_RING_SIZE: usize = 4;
/// Metadata index file, inside the saves root.
pub const INDEX_FILE_NAME: &str = "index.json";
/// Thumbnail target width (16:9) for the primary capture.
pub const THUMBNAIL_WIDTH: u32 = 320;
/// Thumbnail target height.
pub const THUMBNAIL_HEIGHT: u32 = 180;
/// Fallback size when the primary encode exceeds the budget.
pub const THUMBNAIL_FALLBACK_WIDTH: u32 = 160;
/// Fallback thumbnail height.
pub const THUMBNAIL_FALLBACK_HEIGHT: u32 = 90;
/// Hard cap on a stored thumbnail PNG, in bytes.
pub const THUMBNAIL_MAX_BYTES: usize = 64 * 1024;
/// Frames an in-flight capture may survive before it is dropped
/// (save-thumbnails.md §3.2: ~2 s at 60 fps).
pub const THUMBNAIL_TIMEOUT_FRAMES: u64 = 120;

/// Which disjoint class a slot belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SlotKind {
    Quicksave,
    Manual,
    Autosave,
}

/// A single save slot, identified by class plus class-local index
/// (quicksave: 0, manual: 1..=9, autosave: 0..=3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SlotId {
    pub kind: SlotKind,
    pub index: usize,
}

impl SlotId {
    pub const fn quicksave() -> Self {
        SlotId {
            kind: SlotKind::Quicksave,
            index: 0,
        }
    }

    /// Manual slot `n`, where `n` is 1..=9; `None` otherwise.
    pub fn manual(n: usize) -> Option<Self> {
        (1..=MANUAL_SLOT_COUNT).contains(&n).then_some(SlotId {
            kind: SlotKind::Manual,
            index: n,
        })
    }

    /// Autosave ring entry `i`, where `i` is 0..=3; `None` otherwise.
    pub fn autosave(i: usize) -> Option<Self> {
        (i < AUTOSAVE_RING_SIZE).then_some(SlotId {
            kind: SlotKind::Autosave,
            index: i,
        })
    }

    /// Decode the numeric API: 0 = quicksave, 1..=9 = manual,
    /// 10..=13 = autosave ring.
    pub fn from_number(n: usize) -> Option<Self> {
        match n {
            0 => Some(Self::quicksave()),
            1..=MANUAL_SLOT_COUNT => Self::manual(n),
            _ => {
                let ring = n.saturating_sub(MANUAL_SLOT_COUNT + 1);
                Self::autosave(ring)
            }
        }
    }

    /// The numeric API value for this slot (inverse of `from_number`).
    pub fn number(self) -> usize {
        match self.kind {
            SlotKind::Quicksave => 0,
            SlotKind::Manual => self.index,
            SlotKind::Autosave => MANUAL_SLOT_COUNT + 1 + self.index,
        }
    }

    /// Stable index key, e.g. `quicksave`, `manual-01`, `autosave-00`.
    pub fn key(self) -> String {
        match self.kind {
            SlotKind::Quicksave => "quicksave".to_owned(),
            SlotKind::Manual => format!("manual-{:02}", self.index),
            SlotKind::Autosave => format!("autosave-{:02}", self.index),
        }
    }

    /// Slot file name, e.g. `manual-01.json`.
    pub fn file_name(self) -> String {
        format!("{}.json", self.key())
    }

    pub fn path(self, root: &Path) -> PathBuf {
        root.join(self.file_name())
    }

    /// Previous-generation backup path: `<file>.prev`.
    pub fn previous_path(self, root: &Path) -> PathBuf {
        root.join(format!("{}.prev", self.file_name()))
    }

    /// Generation-scoped thumbnail file name, e.g. `manual-01.g3.png`.
    pub fn thumbnail_file_name(self, generation: u64) -> String {
        format!("{}.g{generation}.png", self.key())
    }

    /// Generation-scoped thumbnail path inside the saves root.
    pub fn thumbnail_path(self, root: &Path, generation: u64) -> PathBuf {
        root.join(self.thumbnail_file_name(generation))
    }

    fn is_valid(self) -> bool {
        match self.kind {
            SlotKind::Quicksave => self.index == 0,
            SlotKind::Manual => (1..=MANUAL_SLOT_COUNT).contains(&self.index),
            SlotKind::Autosave => self.index < AUTOSAVE_RING_SIZE,
        }
    }
}

/// All slots, in canonical listing order: quicksave, manual 1..=9,
/// then the autosave ring 0..=3.
pub fn all_slot_ids() -> Vec<SlotId> {
    let mut ids = vec![SlotId::quicksave()];
    ids.extend((1..=MANUAL_SLOT_COUNT).filter_map(SlotId::manual));
    ids.extend((0..AUTOSAVE_RING_SIZE).filter_map(SlotId::autosave));
    ids
}

/// Display / menu metadata for one slot. Every field except the
/// identity fields is `None` for an empty slot. Metadata is
/// display-only: loading always re-parses the envelope itself.
#[derive(Clone, Debug, PartialEq)]
pub struct SlotInfo {
    pub id: SlotId,
    pub kind: SlotKind,
    /// Class-local index (quicksave 0, manual 1..=9, autosave 0..=3).
    pub index: usize,
    /// Numeric API value (0, 1..=9, 10..=13).
    pub number: usize,
    /// Slot file name, e.g. `manual-01.json` (or `...prev` when a
    /// load fell back to the previous generation).
    pub file: String,
    pub occupied: bool,
    /// Monotonic per-slot generation; 0 for a slot with no index entry.
    pub generation: u64,
    /// Wall-clock save time, milliseconds since the Unix epoch.
    pub saved_at_unix_ms: Option<i64>,
    pub sim_time_s: Option<f64>,
    pub step_count: Option<u64>,
    pub warp: Option<f64>,
    pub paused: Option<bool>,
    pub snapshot_version: Option<u32>,
    /// File name (in the saves root) of this generation's thumbnail
    /// PNG, e.g. `manual-01.g3.png`; `None` until Phase 2 capture
    /// lands (or if capture failed — the save is still valid).
    pub thumbnail: Option<String>,
    /// Thumbnail of the `.prev` generation, if one was captured.
    pub previous_thumbnail: Option<String>,
}

impl SlotInfo {
    fn empty(id: SlotId) -> Self {
        SlotInfo {
            id,
            kind: id.kind,
            index: id.index,
            number: id.number(),
            file: id.file_name(),
            occupied: false,
            generation: 0,
            saved_at_unix_ms: None,
            sim_time_s: None,
            step_count: None,
            warp: None,
            paused: None,
            snapshot_version: None,
            thumbnail: None,
            previous_thumbnail: None,
        }
    }

    fn from_meta(id: SlotId, meta: &SlotMeta) -> Self {
        SlotInfo {
            id,
            kind: id.kind,
            index: id.index,
            number: id.number(),
            file: meta.file.clone(),
            occupied: true,
            generation: meta.generation,
            saved_at_unix_ms: Some(meta.saved_at_unix_ms),
            sim_time_s: Some(meta.sim_time_s),
            step_count: Some(meta.step_count),
            warp: Some(meta.warp),
            paused: Some(meta.paused),
            snapshot_version: Some(meta.snapshot_version),
            thumbnail: meta.thumbnail.clone(),
            previous_thumbnail: meta.previous_thumbnail.clone(),
        }
    }
}

fn default_status() -> String {
    "ok".to_owned()
}

/// One slot's entry in `index.json` (demo-owned, display-only).
#[derive(Clone, Debug, Serialize, Deserialize)]
struct SlotMeta {
    generation: u64,
    saved_at_unix_ms: i64,
    sim_time_s: f64,
    step_count: u64,
    warp: f64,
    paused: bool,
    snapshot_version: u32,
    file: String,
    #[serde(default = "default_status")]
    status: String,
    /// Thumbnail PNG file name for `generation`; `None` until the
    /// async Phase 2 capture lands. Backward-compatible: index
    /// files written before thumbnails load with `None`.
    #[serde(default)]
    thumbnail: Option<String>,
    /// Thumbnail PNG of the previous generation (the `.prev` file).
    #[serde(default)]
    previous_thumbnail: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct IndexFile {
    format: String,
    version: u32,
    #[serde(default)]
    slots: BTreeMap<String, SlotMeta>,
}

impl IndexFile {
    fn empty() -> Self {
        IndexFile {
            format: "stellar-save-index".to_owned(),
            version: 1,
            slots: BTreeMap::new(),
        }
    }
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn file_mtime_unix_ms(path: &Path) -> Option<i64> {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
}

fn invalid_slot(message: impl Into<String>) -> SnapshotError {
    SnapshotError::InvalidEnvelope {
        message: message.into(),
    }
}

/// Slot manager rooted at a saves directory (default: `saves/`).
/// Cheap to construct; all state lives in the directory itself.
#[derive(Clone, Debug)]
pub struct SaveManager {
    root: PathBuf,
}

impl SaveManager {
    pub fn new(root: impl AsRef<Path>) -> Self {
        SaveManager {
            root: root.as_ref().to_path_buf(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn index_path(&self) -> PathBuf {
        self.root.join(INDEX_FILE_NAME)
    }

    // -- index helpers -----------------------------------------------------

    fn read_index(&self) -> Result<IndexFile, SnapshotError> {
        let text = fs::read_to_string(self.index_path())?;
        let index: IndexFile = serde_json::from_str(&text)?;
        if index.format != "stellar-save-index" || index.version != 1 {
            return Err(invalid_slot(format!(
                "unrecognised save index (format={:?}, version={})",
                index.format, index.version
            )));
        }
        Ok(index)
    }

    fn write_index(&self, index: &IndexFile) -> Result<(), SnapshotError> {
        fs::create_dir_all(&self.root)?;
        let text = serde_json::to_string_pretty(index).map_err(SnapshotError::from)?;
        write_atomic(self.index_path(), &text)
    }

    /// Rebuild metadata by scanning and parsing the slot files
    /// themselves. Wall time falls back to file mtime; generation
    /// is unknown from a bare envelope, so it is recorded as 0
    /// (the next save of that slot starts again at 1). Corrupt
    /// files get no entry — they are never deleted or rewritten.
    fn rebuild_index_from_scan(&self) -> IndexFile {
        let mut index = IndexFile::empty();
        for id in all_slot_ids() {
            let path = id.path(&self.root);
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            let Ok(snapshot) = Snapshot::from_json(&text) else {
                continue;
            };
            let sim = snapshot.sim();
            index.slots.insert(
                id.key(),
                SlotMeta {
                    generation: 0,
                    saved_at_unix_ms: file_mtime_unix_ms(&path).unwrap_or(0),
                    sim_time_s: snapshot.sim_time_s(),
                    step_count: snapshot.step_count(),
                    warp: sim.warp,
                    paused: sim.paused,
                    snapshot_version: snapshot.version,
                    file: id.file_name(),
                    status: "rebuilt".to_owned(),
                    // Generation is unknown from a bare envelope, so a
                    // rebuilt entry never claims a thumbnail (an orphan
                    // `*.g*.png` must not be paired with a snapshot it
                    // may not depict).
                    thumbnail: None,
                    previous_thumbnail: None,
                },
            );
        }
        index
    }

    /// Valid index, or a scan-rebuilt one if it is missing/corrupt.
    /// The rebuilt copy is *not* persisted here (callers decide);
    /// the snapshot files stay authoritative.
    fn load_or_rebuild_index(&self) -> IndexFile {
        self.read_index()
            .unwrap_or_else(|_| self.rebuild_index_from_scan())
    }

    // -- writing -----------------------------------------------------------

    /// Move an existing destination to its `.prev` backup. Returns
    /// whether a backup was made. Aborts (destination untouched)
    /// if the move fails.
    fn retire_previous(dest: &Path, prev: &Path) -> Result<bool, SnapshotError> {
        if !dest.exists() {
            return Ok(false);
        }
        if prev.exists() {
            fs::remove_file(prev)?;
        }
        fs::rename(dest, prev)?;
        Ok(true)
    }

    fn restore_previous(dest: &Path, prev: &Path) {
        if prev.exists() {
            let _ = fs::rename(prev, dest);
        }
    }

    /// Write an already-validated snapshot into a slot: retire the
    /// previous generation, atomically write, verify what landed,
    /// then update the index. `index` must have been loaded (or
    /// rebuilt from a scan) *before* the destination was touched,
    /// so a rebuild cannot mistake the new file for the old one.
    fn write_snapshot(
        &self,
        id: SlotId,
        snapshot: &Snapshot,
        mut index: IndexFile,
    ) -> Result<SlotInfo, SnapshotError> {
        fs::create_dir_all(&self.root)?;
        let dest = id.path(&self.root);
        let prev = id.previous_path(&self.root);
        let backed_up = Self::retire_previous(&dest, &prev)?;
        if let Err(err) = snapshot.save_to(&dest) {
            if backed_up {
                Self::restore_previous(&dest, &prev);
            }
            return Err(err);
        }
        // Verify what landed before committing any metadata.
        let verified = match Snapshot::load(&dest) {
            Ok(verified) => verified,
            Err(err) => {
                if backed_up {
                    Self::restore_previous(&dest, &prev);
                }
                return Err(err);
            }
        };
        let sim = verified.sim();
        let generation = index
            .slots
            .get(&id.key())
            .map(|m| m.generation)
            .unwrap_or(0)
            + 1;
        // Phase 1 commits with no thumbnail; the retired generation's
        // thumbnail shifts to `previous_thumbnail` (parallel to the
        // `.prev` file) and Phase 2 fills `thumbnail` afterwards.
        let previous_thumbnail = index.slots.get(&id.key()).and_then(|m| m.thumbnail.clone());
        let meta = SlotMeta {
            generation,
            saved_at_unix_ms: now_unix_ms(),
            sim_time_s: verified.sim_time_s(),
            step_count: verified.step_count(),
            warp: sim.warp,
            paused: sim.paused,
            snapshot_version: verified.version,
            file: id.file_name(),
            status: "ok".to_owned(),
            thumbnail: None,
            previous_thumbnail,
        };
        index.slots.insert(id.key(), meta);
        // The snapshot on disk is authoritative; a failed index
        // update leaves a stale (but harmless) index, so it is
        // best-effort rather than failing a verified save.
        let _ = self.write_index(&index);
        Ok(SlotInfo::from_meta(
            id,
            index.slots.get(&id.key()).expect("just inserted"),
        ))
    }

    fn capture(
        &self,
        state: &PhysicsState,
        config: &SimConfig,
        control: &ShipControl,
    ) -> Result<Snapshot, SnapshotError> {
        // Capture + validate fully in memory first: a failed
        // capture (non-boundary / non-finite) touches no file.
        let sim = SimState::new(config.accumulator, config.warp, config.paused);
        let section: &dyn SnapshotSection = control;
        Snapshot::snapshot_world(&state.world, &config.step, &sim, &[section])
    }

    // -- public API --------------------------------------------------------

    /// Save to a slot by class. Autosave ring entries are rejected:
    /// the ring is written only by [`SaveManager::autosave`].
    pub fn save_slot_id(
        &self,
        id: SlotId,
        state: &PhysicsState,
        config: &SimConfig,
        control: &ShipControl,
    ) -> Result<SlotInfo, SnapshotError> {
        if !id.is_valid() {
            return Err(invalid_slot(format!("invalid slot id {id:?}")));
        }
        if id.kind == SlotKind::Autosave {
            return Err(invalid_slot(
                "autosave ring entries are written only by autosave()",
            ));
        }
        let index = self.load_or_rebuild_index();
        let snapshot = self.capture(state, config, control)?;
        self.write_snapshot(id, &snapshot, index)
    }

    /// Save to numeric slot `n`: 0 = quicksave, 1..=9 = manual.
    /// Autosave numbers (10..=13) and anything larger are errors.
    pub fn save_slot(
        &self,
        n: usize,
        state: &PhysicsState,
        config: &SimConfig,
        control: &ShipControl,
    ) -> Result<SlotInfo, SnapshotError> {
        match SlotId::from_number(n) {
            Some(id) => self.save_slot_id(id, state, config, control),
            None => Err(invalid_slot(format!(
                "invalid slot number {n}; expected 0 (quicksave) or 1-{MANUAL_SLOT_COUNT} (manual)"
            ))),
        }
    }

    /// Write one autosave into the ring, oldest-first: the entry
    /// with the lowest generation wins (empty entries first, ties
    /// break by lowest ring index). Never touches manual or
    /// quicksave slots. Returns the [`SlotInfo`] of the entry
    /// written.
    pub fn autosave(
        &self,
        state: &PhysicsState,
        config: &SimConfig,
        control: &ShipControl,
    ) -> Result<SlotInfo, SnapshotError> {
        let id = self.next_autosave_slot();
        let index = self.load_or_rebuild_index();
        let snapshot = self.capture(state, config, control)?;
        self.write_snapshot(id, &snapshot, index)
    }

    fn next_autosave_slot(&self) -> SlotId {
        match self.read_index() {
            Ok(index) => {
                // Lowest generation wins; an absent entry with no
                // file counts as generation 0 (picked first), a
                // file without an entry counts as 1.
                let mut best: Option<(u64, usize)> = None;
                for i in 0..AUTOSAVE_RING_SIZE {
                    let id = SlotId::autosave(i).expect("ring index in range");
                    let key = if !id.path(&self.root).exists() {
                        0
                    } else {
                        index
                            .slots
                            .get(&id.key())
                            .map(|m| m.generation)
                            .unwrap_or(1)
                    };
                    if best.is_none_or(|(best_key, _)| key < best_key) {
                        best = Some((key, i));
                    }
                }
                SlotId::autosave(best.map(|(_, i)| i).unwrap_or(0)).expect("ring index in range")
            }
            Err(_) => {
                // No usable index: fall back to file mtimes —
                // empty entries first (lowest index), then the
                // oldest file (ties break by lowest index).
                let mut best: Option<(u8, i64, usize)> = None;
                for i in 0..AUTOSAVE_RING_SIZE {
                    let id = SlotId::autosave(i).expect("ring index in range");
                    let path = id.path(&self.root);
                    let key = if path.exists() {
                        (1u8, file_mtime_unix_ms(&path).unwrap_or(i64::MAX))
                    } else {
                        (0u8, 0)
                    };
                    if best.is_none_or(|(best_a, best_b, _)| key < (best_a, best_b)) {
                        best = Some((key.0, key.1, i));
                    }
                }
                SlotId::autosave(best.map(|(_, _, i)| i).unwrap_or(0)).expect("ring index in range")
            }
        }
    }

    /// Load a slot by class, swapping it into the live simulation
    /// only after the whole file (including the demo section)
    /// validates. A corrupt or missing primary falls back to the
    /// slot's own `.prev` generation; if that also fails, an error
    /// is returned and the live state is untouched. Never falls
    /// back to a different slot.
    pub fn load_slot_id(
        &self,
        id: SlotId,
        state: &mut PhysicsState,
        config: &mut SimConfig,
        control: &mut ShipControl,
    ) -> Result<SlotInfo, SnapshotError> {
        if !id.is_valid() {
            return Err(invalid_slot(format!("invalid slot id {id:?}")));
        }
        let index = self.load_or_rebuild_index();
        let meta = index.slots.get(&id.key());
        let generation = meta.map(|m| m.generation).unwrap_or(0);
        let thumbnail = meta.and_then(|m| m.thumbnail.clone());
        let previous_thumbnail = meta.and_then(|m| m.previous_thumbnail.clone());
        let dest = id.path(&self.root);
        match self.try_load_file(
            &dest,
            id,
            generation,
            thumbnail.clone(),
            None,
            state,
            config,
            control,
        ) {
            Ok(info) => Ok(info),
            Err(primary_err) => {
                let prev = id.previous_path(&self.root);
                if prev.exists() {
                    if let Ok(info) = self.try_load_file(
                        &prev,
                        id,
                        generation.saturating_sub(1),
                        None,
                        previous_thumbnail,
                        state,
                        config,
                        control,
                    ) {
                        return Ok(info);
                    }
                }
                // An existing-but-unloadable primary is corrupt;
                // record it (best effort) and keep the file.
                if dest.exists() {
                    self.mark_corrupt(id);
                }
                Err(primary_err)
            }
        }
    }

    /// Load numeric slot `n`: 0 = quicksave, 1..=9 = manual,
    /// 10..=13 = autosave ring.
    pub fn load_slot(
        &self,
        n: usize,
        state: &mut PhysicsState,
        config: &mut SimConfig,
        control: &mut ShipControl,
    ) -> Result<SlotInfo, SnapshotError> {
        match SlotId::from_number(n) {
            Some(id) => self.load_slot_id(id, state, config, control),
            None => Err(invalid_slot(format!(
                "invalid slot number {n}; expected 0, 1-{MANUAL_SLOT_COUNT}, or {}\n-{} (autosave ring)",
                MANUAL_SLOT_COUNT + 1,
                MANUAL_SLOT_COUNT + AUTOSAVE_RING_SIZE
            ))),
        }
    }

    /// Decode one file into staging state and swap it in only on
    /// full success. The HUD message is preserved across loads.
    fn try_load_file(
        &self,
        path: &Path,
        id: SlotId,
        generation: u64,
        thumbnail: Option<String>,
        previous_thumbnail: Option<String>,
        state: &mut PhysicsState,
        config: &mut SimConfig,
        control: &mut ShipControl,
    ) -> Result<SlotInfo, SnapshotError> {
        let snapshot = Snapshot::load(path)?;
        let sim_time = snapshot.sim_time_s();
        let step_count = snapshot.step_count();
        let version = snapshot.version;
        // Stage the demo section in a clone so a bad decode cannot
        // leave half-restored control state behind.
        let mut staging = ShipControl {
            orientation: control.orientation,
            spawn_position: control.spawn_position,
            spawn_velocity: control.spawn_velocity,
            mouse_captured: control.mouse_captured,
            show_hud: control.show_hud,
            message: control.message.clone(),
            message_time: control.message_time,
            show_orbit: control.show_orbit,
        };
        let mut sections: Vec<&mut dyn SnapshotSection> = vec![&mut staging];
        snapshot.apply_sections(&mut sections)?;
        let (world, step, sim) = snapshot.into_parts();
        state.world = world;
        config.step = step;
        config.warp = sim.warp;
        config.paused = sim.paused;
        config.accumulator = sim.accumulator_s;
        *control = staging;
        Ok(SlotInfo {
            id,
            kind: id.kind,
            index: id.index,
            number: id.number(),
            file: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            occupied: true,
            generation,
            saved_at_unix_ms: Some(now_unix_ms()),
            sim_time_s: Some(sim_time),
            step_count: Some(step_count),
            warp: Some(sim.warp),
            paused: Some(sim.paused),
            snapshot_version: Some(version),
            thumbnail,
            previous_thumbnail,
        })
    }

    fn mark_corrupt(&self, id: SlotId) {
        let mut index = self.load_or_rebuild_index();
        if let Some(meta) = index.slots.get_mut(&id.key()) {
            meta.status = "corrupt".to_owned();
            let _ = self.write_index(&index);
        }
    }

    /// List every slot (quicksave, manual 1..=9, autosave ring)
    /// with the metadata available for it. A missing or corrupt
    /// `index.json` is rebuilt from a scan of the slot files, so
    /// slots still appear. This never writes anything.
    pub fn list_slots(&self) -> Vec<SlotInfo> {
        let index = self.load_or_rebuild_index();
        all_slot_ids()
            .into_iter()
            .map(|id| self.info_for(id, &index))
            .collect()
    }

    fn info_for(&self, id: SlotId, index: &IndexFile) -> SlotInfo {
        let path = id.path(&self.root);
        if !path.exists() {
            let mut info = SlotInfo::empty(id);
            if let Some(meta) = index.slots.get(&id.key()) {
                info.generation = meta.generation;
            }
            return info;
        }
        if let Some(meta) = index.slots.get(&id.key()) {
            return SlotInfo::from_meta(id, meta);
        }
        // File present but unindexed: parse it for display metadata.
        let mut info = SlotInfo::empty(id);
        info.occupied = true;
        info.saved_at_unix_ms = file_mtime_unix_ms(&path);
        if let Ok(text) = fs::read_to_string(&path) {
            if let Ok(snapshot) = Snapshot::from_json(&text) {
                let sim = snapshot.sim();
                info.sim_time_s = Some(snapshot.sim_time_s());
                info.step_count = Some(snapshot.step_count());
                info.warp = Some(sim.warp);
                info.paused = Some(sim.paused);
                info.snapshot_version = Some(snapshot.version);
            }
        }
        info
    }

    /// Delete a slot by class: primary file, `.prev` backup, its
    /// generation thumbnail PNGs, and index entry. Missing slots
    /// are a no-op, not an error; other slots are never touched.
    pub fn delete_slot_id(&self, id: SlotId) -> Result<(), SnapshotError> {
        if !id.is_valid() {
            return Err(invalid_slot(format!("invalid slot id {id:?}")));
        }
        // Collect thumbnail file names before dropping the index
        // entry, then sweep any generation PNGs left on disk (the
        // index may be missing/corrupt while the PNGs remain).
        let mut thumbnail_names: Vec<String> = self
            .read_index()
            .ok()
            .and_then(|index| index.slots.get(&id.key()).cloned())
            .into_iter()
            .flat_map(|meta| [meta.thumbnail, meta.previous_thumbnail])
            .flatten()
            .collect();
        if let Ok(entries) = fs::read_dir(&self.root) {
            let prefix = format!("{}.g", id.key());
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with(&prefix)
                    && name.ends_with(".png")
                    && !thumbnail_names.contains(&name)
                {
                    thumbnail_names.push(name);
                }
            }
        }
        let mut paths: Vec<PathBuf> = vec![id.path(&self.root), id.previous_path(&self.root)];
        paths.extend(thumbnail_names.into_iter().map(|name| self.root.join(name)));
        for path in paths {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(err.into()),
            }
        }
        if let Ok(mut index) = self.read_index() {
            if index.slots.remove(&id.key()).is_some() {
                self.write_index(&index)?;
            }
        }
        Ok(())
    }

    /// Delete numeric slot `n`: 0 = quicksave, 1..=9 = manual,
    /// 10..=13 = autosave ring.
    pub fn delete_slot(&self, n: usize) -> Result<(), SnapshotError> {
        match SlotId::from_number(n) {
            Some(id) => self.delete_slot_id(id),
            None => Err(invalid_slot(format!("invalid slot number {n}"))),
        }
    }
}

// ---------------------------------------------------------------------------
// Save-slot thumbnails (docs/research/save-thumbnails.md)
// ---------------------------------------------------------------------------
//
// Phase 1 (the synchronous `SaveManager::save_slot` / `autosave` write)
// is unchanged except that it commits `thumbnail: null` and shifts the
// retired generation's thumbnail into `previous_thumbnail`. Phase 2 is
// fire-and-forget decoration: `request_thumbnail` enqueues a
// `(slot, generation)` request, [`thumbnail_capture_system`] spawns at
// most one `Screenshot::primary_window()` per frame, and its observer
// downscales to 320x180 (160x90 fallback), encodes a PNG in memory,
// writes `<key>.g<n>.png` atomically, and only then patches
// `index.json`. A capture failure, a stale generation, or quitting
// before the observer fires leaves `thumbnail: null`; the save is
// unaffected. Requests must not be enqueued under `--bench` or on
// wasm32 (no primary window); the orchestrator gates registration.
//
// Note: this module may only edit `save.rs`, so there is no direct
// `image` dependency. The PNG encoder and downscaler below are
// std-only (fixed-Huffman DEFLATE, see `deflate_fixed`) and produce
// the same 320x180 RGB8 PNG the brief specifies; swapping them for
// the `image` crate later only changes `encode_png_rgb8` /
// `downscale_rgba8` internals.

/// Atomic byte write mirroring the engine's `write_atomic` discipline
/// (sibling temp `<file>.tmp.<pid>`, flush + `sync_all`, then rename;
/// on failure the temp is removed and the destination untouched).
/// The engine helper takes `&str` only, so PNG bytes need this local
/// sibling rather than a second hand-rolled rename.
pub fn write_atomic_bytes(path: impl AsRef<Path>, bytes: &[u8]) -> Result<(), SnapshotError> {
    let path = path.as_ref();
    let file_name = path.file_name().ok_or_else(|| SnapshotError::InvalidPath {
        path: path.display().to_string(),
        message: "path has no file name".to_owned(),
    })?;
    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    let temp = parent.join(format!(
        "{}.tmp.{}",
        file_name.to_string_lossy(),
        std::process::id()
    ));
    let write_result = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&temp)?;
        file.write_all(bytes)?;
        file.flush()?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_result {
        let _ = fs::remove_file(&temp);
        return Err(err.into());
    }
    if fs::rename(&temp, path).is_err() {
        let _ = fs::remove_file(path);
        if let Err(err) = fs::rename(&temp, path) {
            let _ = fs::remove_file(&temp);
            return Err(err.into());
        }
    }
    Ok(())
}

const fn crc32_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = i as u32;
        let mut k = 0;
        while k < 8 {
            crc = if crc & 1 != 0 {
                0xEDB8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
            k += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

fn crc32(data: &[u8]) -> u32 {
    const TABLE: [u32; 256] = crc32_table();
    let mut crc = !0u32;
    for &byte in data {
        crc = TABLE[((crc ^ byte as u32) & 0xff) as usize] ^ (crc >> 8);
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65_521;
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + byte as u32) % MOD;
        b = (b + a) % MOD;
    }
    (b << 16) | a
}

struct BitWriter {
    bytes: Vec<u8>,
    bit_buf: u32,
    bit_count: u32,
}

impl BitWriter {
    fn new() -> Self {
        BitWriter {
            bytes: Vec::new(),
            bit_buf: 0,
            bit_count: 0,
        }
    }
    /// Append `count` bits, least-significant bit first (DEFLATE data
    /// elements other than Huffman codes).
    fn write_bits(&mut self, value: u32, count: u32) {
        self.bit_buf |= value << self.bit_count;
        self.bit_count += count;
        while self.bit_count >= 8 {
            self.bytes.push((self.bit_buf & 0xff) as u8);
            self.bit_buf >>= 8;
            self.bit_count -= 8;
        }
    }
    /// Append a Huffman code, most-significant bit first.
    fn write_huffman(&mut self, code: u32, len: u32) {
        let mut reversed = 0u32;
        for i in 0..len {
            reversed = (reversed << 1) | ((code >> i) & 1);
        }
        self.write_bits(reversed, len);
    }
    fn finish(mut self) -> Vec<u8> {
        if self.bit_count > 0 {
            self.bytes.push((self.bit_buf & 0xff) as u8);
        }
        self.bytes
    }
}

fn write_fixed_symbol(writer: &mut BitWriter, sym: u16) {
    match sym {
        0..=143 => writer.write_huffman(48 + sym as u32, 8),
        144..=255 => writer.write_huffman(400 + sym as u32 - 144, 9),
        256..=279 => writer.write_huffman(sym as u32 - 256, 7),
        _ => writer.write_huffman(192 + sym as u32 - 280, 8),
    }
}

const LENGTH_BASES: [usize; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LENGTH_EXTRA: [u32; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASES: [usize; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12_289, 16_385, 24_577,
];
const DIST_EXTRA: [u32; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

fn length_code(length: usize) -> (u16, u32, u32) {
    // 258 is encoded with code 285 and no extra bits, not 284+extra.
    if length == 258 {
        return (285, 0, 0);
    }
    let mut idx = 0;
    for (i, &base) in LENGTH_BASES.iter().enumerate() {
        if base <= length {
            idx = i;
        }
    }
    (
        257 + idx as u16,
        (length - LENGTH_BASES[idx]) as u32,
        LENGTH_EXTRA[idx],
    )
}

fn distance_code(distance: usize) -> (u32, u32, u32) {
    let mut idx = 0;
    for (i, &base) in DIST_BASES.iter().enumerate() {
        if base <= distance {
            idx = i;
        }
    }
    (
        idx as u32,
        (distance - DIST_BASES[idx]) as u32,
        DIST_EXTRA[idx],
    )
}

/// Encode `input` as a zlib stream containing one fixed-Huffman
/// DEFLATE block with greedy LZ77. Sufficient for smooth 320x180
/// thumbnails; incompressible (noisy) input simply grows past the
/// budget and the caller falls back / drops the thumbnail.
fn deflate_fixed(input: &[u8]) -> Vec<u8> {
    let mut writer = BitWriter::new();
    writer.write_bits(1, 1); // BFINAL
    writer.write_bits(1, 2); // BTYPE = 01 (fixed Huffman)
    if input.is_empty() {
        write_fixed_symbol(&mut writer, 256);
    } else {
        const HEAD_SIZE: usize = 1 << 15;
        let hash = |pos: usize| -> usize {
            (((input[pos] as usize) << 10)
                ^ ((input[pos + 1] as usize) << 5)
                ^ input[pos + 2] as usize)
                & (HEAD_SIZE - 1)
        };
        let mut head = vec![-1i32; HEAD_SIZE];
        let mut prev = vec![-1i32; input.len()];
        let mut insert = |pos: usize, head: &mut [i32], prev: &mut [i32]| {
            if pos + 2 < input.len() {
                let h = hash(pos);
                prev[pos] = head[h];
                head[h] = pos as i32;
            }
        };
        let mut pos = 0usize;
        while pos < input.len() {
            let mut best_len = 0usize;
            let mut best_dist = 0usize;
            if pos + 3 <= input.len() {
                let mut candidate = head[hash(pos)];
                let mut steps = 0;
                while candidate >= 0 && steps < 32 {
                    let start = candidate as usize;
                    if pos - start <= 32_768 {
                        let max_len = (258usize).min(input.len() - pos);
                        let mut len = 0;
                        while len < max_len && input[start + len] == input[pos + len] {
                            len += 1;
                        }
                        if len > best_len {
                            best_len = len;
                            best_dist = pos - start;
                            if len >= 258 {
                                break;
                            }
                        }
                    }
                    candidate = prev[start];
                    steps += 1;
                }
            }
            if best_len >= 3 {
                let (code, extra, extra_bits) = length_code(best_len);
                write_fixed_symbol(&mut writer, code);
                if extra_bits > 0 {
                    writer.write_bits(extra, extra_bits);
                }
                let (dist_code, dist_extra, dist_bits) = distance_code(best_dist);
                writer.write_huffman(dist_code, 5);
                if dist_bits > 0 {
                    writer.write_bits(dist_extra, dist_bits);
                }
                for p in pos..pos + best_len {
                    insert(p, &mut head, &mut prev);
                }
                pos += best_len;
            } else {
                write_fixed_symbol(&mut writer, input[pos] as u16);
                insert(pos, &mut head, &mut prev);
                pos += 1;
            }
        }
        write_fixed_symbol(&mut writer, 256);
    }
    let mut out = vec![0x78, 0x01];
    out.extend_from_slice(&writer.finish());
    out.extend_from_slice(&adler32(input).to_be_bytes());
    out
}

fn write_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// Encode RGB8 pixels (`width * height * 3` bytes) as a PNG.
/// Filter type 0 on every scanline; compression is `deflate_fixed`.
pub fn encode_png_rgb8(rgb: &[u8], width: u32, height: u32) -> Result<Vec<u8>, SnapshotError> {
    if width == 0 || height == 0 || rgb.len() != width as usize * height as usize * 3 {
        return Err(SnapshotError::InvalidEnvelope {
            message: format!(
                "encode_png_rgb8: bad shape {width}x{height} with {} bytes",
                rgb.len()
            ),
        });
    }
    let mut raw = Vec::with_capacity(height as usize * (1 + width as usize * 3));
    for y in 0..height as usize {
        raw.push(0u8);
        raw.extend_from_slice(&rgb[y * width as usize * 3..(y + 1) * width as usize * 3]);
    }
    let mut out = Vec::with_capacity(raw.len() + 64);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit RGB, no interlace
    write_png_chunk(&mut out, b"IHDR", &ihdr);
    write_png_chunk(&mut out, b"IDAT", &deflate_fixed(&raw));
    write_png_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

fn encode_png_rgb8_capped(
    rgb: &[u8],
    width: u32,
    height: u32,
    max_bytes: usize,
) -> Option<Vec<u8>> {
    let png = encode_png_rgb8(rgb, width, height).ok()?;
    (png.len() <= max_bytes).then_some(png)
}

/// Centre-crop rectangle `(x, y, width, height)` of `width`x`height`
/// with a 16:9 aspect ratio.
fn crop_to_16_9(width: u32, height: u32) -> (u32, u32, u32, u32) {
    if width == 0 || height == 0 {
        return (0, 0, width, height);
    }
    if width as u64 * 9 > height as u64 * 16 {
        let crop_w = ((height as u64 * 16) / 9).max(1) as u32;
        ((width - crop_w) / 2, 0, crop_w, height)
    } else {
        let crop_h = ((width as u64 * 9) / 16).max(1) as u32;
        (0, (height - crop_h) / 2, width, crop_h)
    }
}

fn source_pixel(data: &[u8], width: u32, x: u32, y: u32, channels: usize, bgra: bool) -> [f32; 3] {
    let idx = (y as usize * width as usize + x as usize) * channels;
    match channels {
        1 => [data[idx] as f32, data[idx] as f32, data[idx] as f32],
        3 => [data[idx] as f32, data[idx + 1] as f32, data[idx + 2] as f32],
        _ if bgra => [data[idx + 2] as f32, data[idx + 1] as f32, data[idx] as f32],
        _ => [data[idx] as f32, data[idx + 1] as f32, data[idx + 2] as f32],
    }
}

/// Centre-crop to 16:9 and bilinearly downscale to `dst_w`x`dst_h`.
/// Input is 1/3/4-channel 8-bit pixels; `bgra` swaps the first and
/// last channels. Output is always RGB8 (alpha dropped).
fn downscale_rgba8(
    data: &[u8],
    width: u32,
    height: u32,
    channels: usize,
    bgra: bool,
    dst_w: u32,
    dst_h: u32,
) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || dst_w == 0 || dst_h == 0 || !(1..=4).contains(&channels) {
        return None;
    }
    if data.len() != width as usize * height as usize * channels {
        return None;
    }
    let (crop_x, crop_y, crop_w, crop_h) = crop_to_16_9(width, height);
    let mut out = Vec::with_capacity(dst_w as usize * dst_h as usize * 3);
    for dy in 0..dst_h {
        for dx in 0..dst_w {
            let sx = crop_x as f32 + (dx as f32 + 0.5) * crop_w as f32 / dst_w as f32 - 0.5;
            let sy = crop_y as f32 + (dy as f32 + 0.5) * crop_h as f32 / dst_h as f32 - 0.5;
            let x0 = sx
                .floor()
                .clamp(crop_x as f32, (crop_x + crop_w - 1) as f32) as u32;
            let y0 = sy
                .floor()
                .clamp(crop_y as f32, (crop_y + crop_h - 1) as f32) as u32;
            let x1 = (x0 + 1).min(crop_x + crop_w - 1);
            let y1 = (y0 + 1).min(crop_y + crop_h - 1);
            let fx = (sx - x0 as f32).clamp(0.0, 1.0);
            let fy = (sy - y0 as f32).clamp(0.0, 1.0);
            let p00 = source_pixel(data, width, x0, y0, channels, bgra);
            let p10 = source_pixel(data, width, x1, y0, channels, bgra);
            let p01 = source_pixel(data, width, x0, y1, channels, bgra);
            let p11 = source_pixel(data, width, x1, y1, channels, bgra);
            for c in 0..3 {
                let top = p00[c] * (1.0 - fx) + p10[c] * fx;
                let bottom = p01[c] * (1.0 - fx) + p11[c] * fx;
                out.push((top * (1.0 - fy) + bottom * fy).round().clamp(0.0, 255.0) as u8);
            }
        }
    }
    Some(out)
}

fn encode_thumbnail_sized(
    data: &[u8],
    width: u32,
    height: u32,
    channels: usize,
    bgra: bool,
    dst_w: u32,
    dst_h: u32,
    max_bytes: usize,
) -> Option<Vec<u8>> {
    let rgb = downscale_rgba8(data, width, height, channels, bgra, dst_w, dst_h)?;
    encode_png_rgb8_capped(&rgb, dst_w, dst_h, max_bytes)
}

/// Downscale raw 8-bit pixels to a thumbnail PNG, trying 320x180
/// first and falling back to 160x90 when the encode exceeds the
/// 64 KiB budget. `None` when the input is unusable or even the
/// fallback is over budget (the caller then leaves `thumbnail: null`).
fn encode_thumbnail_pixels(
    data: &[u8],
    width: u32,
    height: u32,
    channels: usize,
    bgra: bool,
) -> Option<Vec<u8>> {
    encode_thumbnail_sized(
        data,
        width,
        height,
        channels,
        bgra,
        THUMBNAIL_WIDTH,
        THUMBNAIL_HEIGHT,
        THUMBNAIL_MAX_BYTES,
    )
    .or_else(|| {
        encode_thumbnail_sized(
            data,
            width,
            height,
            channels,
            bgra,
            THUMBNAIL_FALLBACK_WIDTH,
            THUMBNAIL_FALLBACK_HEIGHT,
            THUMBNAIL_MAX_BYTES,
        )
    })
}

/// Encode a captured frame as a thumbnail PNG. Only 8-bit RGBA/BGRA
/// formats are accepted: float formats, uninitialised images, and
/// other formats yield `None` (degrade to `thumbnail: null`).
/// This is the pure core of the `ScreenshotCaptured` observer.
pub fn encode_thumbnail(image: &Image) -> Option<Vec<u8>> {
    let (channels, bgra) = match image.texture_descriptor.format {
        TextureFormat::Rgba8Unorm | TextureFormat::Rgba8UnormSrgb => (4, false),
        TextureFormat::Bgra8Unorm | TextureFormat::Bgra8UnormSrgb => (4, true),
        _ => return None,
    };
    let data = image.data.as_ref()?;
    encode_thumbnail_pixels(data, image.width(), image.height(), channels, bgra)
}

/// Whether a captured thumbnail for `requested` may be committed:
/// the index must name exactly that generation and the snapshot
/// file must still exist. Stale, deleted, or overwritten slots are
/// rejected, so a late capture never overwrites a newer generation.
pub fn should_commit_thumbnail(
    requested: u64,
    index_generation: Option<u64>,
    snapshot_exists: bool,
) -> bool {
    requested > 0 && index_generation == Some(requested) && snapshot_exists
}

fn prune_superseded_thumbnails(root: &Path, id: SlotId, keep: &[String]) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let prefix = format!("{}.g", id.key());
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(&prefix) && name.ends_with(".png") && !keep.contains(&name) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Phase 2 commit: write `png_bytes` to the generation-scoped file
/// and patch `index.json` (`thumbnail` only, never
/// `previous_thumbnail`). Returns `Ok(true)` when patched,
/// `Ok(false)` when dropped as stale / unpatchable (the PNG may be
/// left as a harmless orphan), and `Err` only when the PNG write
/// itself failed. Never overwrites a newer generation: the stale
/// check runs before the write and again before the index patch,
/// and an existing file for this generation is not rewritten.
pub fn commit_thumbnail_bytes(
    root: &Path,
    id: SlotId,
    generation: u64,
    png_bytes: &[u8],
) -> Result<bool, SnapshotError> {
    let manager = SaveManager::new(root);
    let Ok(index) = manager.read_index() else {
        return Ok(false);
    };
    if !should_commit_thumbnail(
        generation,
        index.slots.get(&id.key()).map(|m| m.generation),
        id.path(root).exists(),
    ) {
        return Ok(false);
    }
    let file_name = id.thumbnail_file_name(generation);
    let dest = id.thumbnail_path(root, generation);
    if !dest.exists() {
        write_atomic_bytes(&dest, png_bytes)?;
    }
    // Re-check after the write: a save in between makes this stale.
    let mut index = match manager.read_index() {
        Ok(index) => index,
        Err(_) => return Ok(false),
    };
    if !should_commit_thumbnail(
        generation,
        index.slots.get(&id.key()).map(|m| m.generation),
        id.path(root).exists(),
    ) {
        return Ok(false);
    }
    let Some(meta) = index.slots.get_mut(&id.key()) else {
        return Ok(false);
    };
    if meta.thumbnail.as_deref() != Some(file_name.as_str()) {
        meta.thumbnail = Some(file_name.clone());
        if manager.write_index(&index).is_err() {
            // Orphan PNG, untouched index: still a valid save.
            return Ok(false);
        }
    }
    let previous = index
        .slots
        .get(&id.key())
        .and_then(|m| m.previous_thumbnail.clone());
    let mut keep = vec![file_name];
    if let Some(previous) = previous {
        keep.push(previous);
    }
    prune_superseded_thumbnails(root, id, &keep);
    Ok(true)
}

impl SaveManager {
    /// Path of the thumbnail PNG for `generation` in this root.
    pub fn thumbnail_path(&self, id: SlotId, generation: u64) -> PathBuf {
        id.thumbnail_path(&self.root, generation)
    }

    /// Phase 2 commit for this manager's root; see
    /// [`commit_thumbnail_bytes`].
    pub fn commit_thumbnail(
        &self,
        id: SlotId,
        generation: u64,
        png_bytes: &[u8],
    ) -> Result<bool, SnapshotError> {
        commit_thumbnail_bytes(&self.root, id, generation, png_bytes)
    }
}

// -- Phase 2 request queue / capture system -------------------------------

/// One pending thumbnail capture. `requested_frame` is the
/// [`ThumbnailRequests`] frame counter at enqueue time;
/// `spawned_frame` is set when the `Screenshot` entity is spawned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThumbnailRequest {
    pub slot: SlotId,
    pub generation: u64,
    pub requested_frame: u64,
    pub spawned_frame: u64,
}

/// Demo resource: a FIFO of thumbnail requests with at most one
/// capture in flight. Duplicate `(slot, generation)` requests
/// (already queued or in flight) are dropped on enqueue.
#[derive(Resource, Debug, Default)]
pub struct ThumbnailRequests {
    queue: VecDeque<ThumbnailRequest>,
    in_flight: Option<ThumbnailRequest>,
    /// Frame counter, incremented once per [`thumbnail_capture_system`].
    frame: u64,
}

impl ThumbnailRequests {
    /// Enqueue `request`, dropping exact duplicates.
    pub fn enqueue(&mut self, request: ThumbnailRequest) {
        let duplicate = self
            .queue
            .iter()
            .chain(self.in_flight.iter())
            .any(|queued| queued.slot == request.slot && queued.generation == request.generation);
        if !duplicate {
            self.queue.push_back(request);
        }
    }

    /// Enqueue a capture for `(slot, generation)`.
    pub fn request(&mut self, slot: SlotId, generation: u64) {
        self.enqueue(ThumbnailRequest {
            slot,
            generation,
            requested_frame: self.frame,
            spawned_frame: 0,
        });
    }

    pub fn queued(&self) -> usize {
        self.queue.len()
    }

    pub fn in_flight(&self) -> Option<ThumbnailRequest> {
        self.in_flight
    }

    fn clear_in_flight_if_matches(&mut self, slot: SlotId, generation: u64) {
        if self
            .in_flight
            .is_some_and(|queued| queued.slot == slot && queued.generation == generation)
        {
            self.in_flight = None;
        }
    }
}

/// Enqueue a Phase 2 capture for `(slot, generation)` after a
/// Phase 1 save returns. No-op for generation 0 (no index entry).
/// The caller must not invoke this under `--bench` or on wasm32.
pub fn request_thumbnail(requests: &mut ThumbnailRequests, slot: SlotId, generation: u64) {
    if generation > 0 {
        requests.request(slot, generation);
    }
}

/// Enqueue a capture for the slot a save just wrote.
pub fn request_thumbnail_for(requests: &mut ThumbnailRequests, info: &SlotInfo) {
    request_thumbnail(requests, info.id, info.generation);
}

/// Saves root used by [`thumbnail_capture_system`]. Defaults to
/// `saves/`, matching `quicksave()`.
#[derive(Resource, Clone, Debug)]
pub struct ThumbnailSaveRoot(pub PathBuf);

impl Default for ThumbnailSaveRoot {
    fn default() -> Self {
        ThumbnailSaveRoot(PathBuf::from("saves"))
    }
}

/// Observer for one spawned `Screenshot`: clear the in-flight
/// marker, encode, and commit best-effort. The handler clears
/// `in_flight` only if it still names this request, so a late
/// observer cannot cancel a newer capture started after a timeout.
fn thumbnail_observer(
    root: PathBuf,
    slot: SlotId,
    generation: u64,
) -> impl FnMut(On<ScreenshotCaptured>, Option<ResMut<ThumbnailRequests>>) {
    move |captured: On<ScreenshotCaptured>, requests: Option<ResMut<ThumbnailRequests>>| {
        if let Some(mut requests) = requests {
            requests.clear_in_flight_if_matches(slot, generation);
        }
        let Some(png) = encode_thumbnail(&captured.image) else {
            warn!(
                "thumbnail capture for {} generation {generation} dropped: unusable frame",
                slot.key()
            );
            return;
        };
        match SaveManager::new(&root).commit_thumbnail(slot, generation, &png) {
            Ok(true) => {}
            Ok(false) => {
                // Stale generation (or unpatchable index): drop silently.
            }
            Err(err) => {
                warn!(
                    "thumbnail capture for {} generation {generation} failed: {err}",
                    slot.key()
                );
            }
        }
    }
}

/// Drain at most one thumbnail request per frame. Spawns
/// `Screenshot::primary_window()` with a [`thumbnail_observer`],
/// times out a capture that never lands after
/// [`THUMBNAIL_TIMEOUT_FRAMES`], and leaves queued requests alone
/// when there is no window. Register in `Update` (after the save
/// key handler that enqueues); do not register under `--bench`
/// or on wasm32.
pub fn thumbnail_capture_system(
    mut commands: Commands,
    mut requests: ResMut<ThumbnailRequests>,
    root: Res<ThumbnailSaveRoot>,
    windows: Query<(), With<Window>>,
) {
    requests.frame = requests.frame.wrapping_add(1);
    if let Some(in_flight) = requests.in_flight {
        if requests.frame.saturating_sub(in_flight.spawned_frame) >= THUMBNAIL_TIMEOUT_FRAMES {
            warn!(
                "thumbnail capture for {} generation {} timed out after {THUMBNAIL_TIMEOUT_FRAMES} frames",
                in_flight.slot.key(),
                in_flight.generation
            );
            requests.in_flight = None;
        }
    }
    if requests.in_flight.is_some() || windows.is_empty() {
        return;
    }
    let Some(mut request) = requests.queue.pop_front() else {
        return;
    };
    request.spawned_frame = requests.frame;
    requests.in_flight = Some(request);
    let root_path = root.0.clone();
    commands
        .spawn(Screenshot::primary_window())
        .observe(thumbnail_observer(
            root_path,
            request.slot,
            request.generation,
        ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use stellar_engine::physics::{Body, BodyId, Kind, PhysicsWorld, StepConfig};

    fn test_control() -> ShipControl {
        ShipControl {
            orientation: Quat::from_rotation_y(0.3),
            spawn_position: Vec3d::new(1.0e8, 2.0, -3.0),
            spawn_velocity: Vec3d::new(0.0, 1000.0, 0.0),
            mouse_captured: true,
            show_hud: false,
            message: String::new(),
            message_time: 0.0,
            show_orbit: false,
        }
    }

    fn test_world() -> PhysicsWorld {
        let mut world = PhysicsWorld::new();
        let mut ship = Body::new(BodyId(0), "Ship", Kind::Ship, 1.0, 20.0);
        ship.position = Vec3d::new(1.0e8, 0.0, 0.0);
        ship.velocity = Vec3d::new(0.0, 1000.0, 0.0);
        world.add(ship);
        world
    }

    #[test]
    fn ship_control_section_roundtrip() {
        let control = test_control();
        let encoded = control.encode().unwrap();
        let mut restored = ShipControl {
            orientation: Quat::IDENTITY,
            spawn_position: Vec3d::ZERO,
            spawn_velocity: Vec3d::ZERO,
            mouse_captured: false,
            show_hud: true,
            message: String::new(),
            message_time: 0.0,
            show_orbit: true,
        };
        restored.decode(&encoded, DEMO_SECTION_VERSION).unwrap();
        assert!((restored.orientation - control.orientation).length() < 1e-6);
        assert_eq!(restored.spawn_position, control.spawn_position);
        assert_eq!(restored.spawn_velocity, control.spawn_velocity);
        assert_eq!(restored.mouse_captured, control.mouse_captured);
        assert_eq!(restored.show_hud, control.show_hud);
        assert_eq!(restored.show_orbit, control.show_orbit);
    }

    #[test]
    fn ship_control_decode_rejects_bad_payloads() {
        let mut control = test_control();
        // Zero quaternion.
        let bad = json!({
            "orientation": [0.0, 0.0, 0.0, 0.0],
            "show_hud": true, "show_orbit": true, "mouse_captured": false,
            "spawn_position": [0.0, 0.0, 0.0], "spawn_velocity": [0.0, 0.0, 0.0]
        });
        assert!(control.decode(&bad, DEMO_SECTION_VERSION).is_err());
        // Missing field.
        let missing = json!({
            "orientation": [0.0, 0.0, 0.0, 1.0],
            "show_hud": true, "show_orbit": true, "mouse_captured": false,
            "spawn_position": [0.0, 0.0, 0.0]
        });
        assert!(control.decode(&missing, DEMO_SECTION_VERSION).is_err());
        // Wrong section version.
        let good = test_control().encode().unwrap();
        assert!(control.decode(&good, 99).is_err());
        // Rejected decodes left the live state alone.
        assert_eq!(control.spawn_position, Vec3d::new(1.0e8, 2.0, -3.0));
    }

    #[test]
    fn snapshot_file_roundtrip_restores_world_sim_and_control() {
        let world = test_world();
        let step = StepConfig::default();
        let sim = SimState::new(0.37, 100.0, true);
        let control = test_control();
        let path = std::env::temp_dir().join(format!(
            "stellar-demo-quicksave-{}-test.json",
            std::process::id()
        ));
        let _ = fs::remove_file(&path);
        let section: &dyn SnapshotSection = &control;
        Snapshot::save(&path, &world, &step, &sim, &[section]).unwrap();

        let mut loaded = Snapshot::load(&path).unwrap();
        assert_eq!(loaded.sim(), sim);
        let mut restored = test_control();
        restored.orientation = Quat::IDENTITY;
        restored.show_hud = true;
        let mut sections: Vec<&mut dyn SnapshotSection> = vec![&mut restored];
        loaded.apply_sections(&mut sections).unwrap();
        let (loaded_world, loaded_step, loaded_sim) = loaded.into_parts();
        assert_eq!(loaded_sim, sim);
        assert_eq!(loaded_step.softening, step.softening);
        assert_eq!(loaded_world.bodies.len(), 1);
        assert_eq!(loaded_world.bodies[0].position, world.bodies[0].position);
        assert_eq!(loaded_world.bodies[0].velocity, world.bodies[0].velocity);
        assert!((restored.orientation - control.orientation).length() < 1e-6);
        assert_eq!(restored.show_hud, control.show_hud);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn corrupt_and_missing_saves_are_errors_not_panics() {
        let path = std::env::temp_dir().join(format!(
            "stellar-demo-corrupt-{}-test.json",
            std::process::id()
        ));
        let _ = fs::remove_file(&path);
        fs::write(&path, "not json {{").unwrap();
        assert!(matches!(
            Snapshot::load(&path).unwrap_err(),
            SnapshotError::BadJson(_)
        ));
        let _ = fs::remove_file(&path);
        assert!(matches!(
            Snapshot::load(&path).unwrap_err(),
            SnapshotError::Io(_)
        ));
    }

    // -- SaveManager slot tests -------------------------------------------

    use std::sync::atomic::{AtomicUsize, Ordering};

    fn temp_root(name: &str) -> PathBuf {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("stellar-demo-{name}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn state_with(sim_time_s: f64, step_count: u64) -> (PhysicsState, SimConfig) {
        let mut world = test_world();
        world.sim_time_s = sim_time_s;
        world.step_count = step_count;
        (
            PhysicsState::new(world),
            SimConfig {
                step: StepConfig::default(),
                warp: 1.0,
                paused: false,
                accumulator: 0.0,
            },
        )
    }

    #[test]
    fn slot_isolation_saving_slot2_does_not_touch_slot1() {
        let root = temp_root("isolation");
        let mgr = SaveManager::new(&root);
        let control = test_control();

        let (state, mut config) = state_with(10.0, 100);
        config.warp = 10.0;
        mgr.save_slot(1, &state, &config, &control).unwrap();
        let slot1_bytes = fs::read(root.join("manual-01.json")).unwrap();

        let (state2, mut config2) = state_with(20.0, 200);
        config2.warp = 100.0;
        mgr.save_slot(2, &state2, &config2, &control).unwrap();

        assert_eq!(
            fs::read(root.join("manual-01.json")).unwrap(),
            slot1_bytes,
            "saving slot 2 must not touch slot 1"
        );

        // Each slot loads back its own state.
        let (mut live, mut live_cfg) = state_with(0.0, 0);
        let mut live_control = test_control();
        let info = mgr
            .load_slot(1, &mut live, &mut live_cfg, &mut live_control)
            .unwrap();
        assert_eq!(info.sim_time_s, Some(10.0));
        assert_eq!(live.world.sim_time_s, 10.0);
        assert_eq!(live_cfg.warp, 10.0);
        let info = mgr
            .load_slot(2, &mut live, &mut live_cfg, &mut live_control)
            .unwrap();
        assert_eq!(info.sim_time_s, Some(20.0));
        assert_eq!(live.world.step_count, 200);
        assert_eq!(live_cfg.warp, 100.0);

        let listed = mgr.list_slots();
        assert_eq!(listed.len(), 1 + MANUAL_SLOT_COUNT + AUTOSAVE_RING_SIZE);
        let slot1 = listed
            .iter()
            .find(|s| s.id == SlotId::manual(1).unwrap())
            .unwrap();
        assert!(slot1.occupied);
        assert_eq!(slot1.warp, Some(10.0));
        assert_eq!(slot1.step_count, Some(100));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn autosave_ring_rotates_and_never_touches_manual_or_quicksave() {
        let root = temp_root("autosave-ring");
        let mgr = SaveManager::new(&root);
        let control = test_control();

        // Establish a quicksave and a manual save first.
        let (state, config) = state_with(0.5, 5);
        mgr.save_slot(0, &state, &config, &control).unwrap();
        let (state, config) = state_with(0.6, 6);
        mgr.save_slot(1, &state, &config, &control).unwrap();
        let quick_bytes = fs::read(root.join("quicksave.json")).unwrap();
        let manual_bytes = fs::read(root.join("manual-01.json")).unwrap();

        // Five autosaves: ring must take 00, 01, 02, 03, then 00 again.
        for i in 1..=5u64 {
            let (state, mut config) = state_with(i as f64, i * 10);
            config.warp = i as f64;
            let info = mgr.autosave(&state, &config, &control).unwrap();
            assert_eq!(info.kind, SlotKind::Autosave);
            assert_eq!(info.index, (i - 1) as usize % AUTOSAVE_RING_SIZE);
        }

        let sim_time_of = |i: usize| {
            Snapshot::load(root.join(format!("autosave-{i:02}.json")))
                .unwrap()
                .sim_time_s()
        };
        assert_eq!(
            sim_time_of(0),
            5.0,
            "5th autosave evicts the oldest (autosave-00)"
        );
        assert_eq!(sim_time_of(1), 2.0);
        assert_eq!(sim_time_of(2), 3.0);
        assert_eq!(sim_time_of(3), 4.0);

        assert_eq!(fs::read(root.join("quicksave.json")).unwrap(), quick_bytes);
        assert_eq!(fs::read(root.join("manual-01.json")).unwrap(), manual_bytes);

        let listed = mgr.list_slots();
        assert!(
            listed
                .iter()
                .filter(|s| s.kind == SlotKind::Autosave && s.occupied)
                .count()
                == AUTOSAVE_RING_SIZE
        );
        let ring0 = listed
            .iter()
            .find(|s| s.id == SlotId::autosave(0).unwrap())
            .unwrap();
        assert_eq!(ring0.generation, 2, "autosave-00 was written twice");
        assert_eq!(ring0.sim_time_s, Some(5.0));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn metadata_roundtrip_via_index_and_list_slots() {
        let root = temp_root("metadata");
        let mgr = SaveManager::new(&root);
        let (mut state, mut config) = state_with(123.5, 42);
        config.warp = 100.0;
        config.paused = true;
        let info = mgr.save_slot(3, &state, &config, &test_control()).unwrap();
        assert_eq!(info.generation, 1);
        assert_eq!(info.sim_time_s, Some(123.5));
        assert_eq!(info.step_count, Some(42));
        assert_eq!(info.warp, Some(100.0));
        assert_eq!(info.paused, Some(true));
        assert!(info.saved_at_unix_ms.is_some_and(|ms| ms > 0));

        // The on-disk index carries the same metadata.
        let index: Value =
            serde_json::from_str(&fs::read_to_string(root.join(INDEX_FILE_NAME)).unwrap()).unwrap();
        let meta = &index["slots"]["manual-03"];
        assert_eq!(index["format"], "stellar-save-index");
        assert_eq!(meta["generation"], 1);
        assert_eq!(meta["sim_time_s"], 123.5);
        assert_eq!(meta["step_count"], 42);
        assert_eq!(meta["warp"], 100.0);
        assert_eq!(meta["paused"], true);
        assert!(meta["saved_at_unix_ms"].as_i64().is_some_and(|ms| ms > 0));

        // A fresh manager over the same directory lists it identically.
        let mgr2 = SaveManager::new(&root);
        let listed = mgr2
            .list_slots()
            .into_iter()
            .find(|s| s.id == SlotId::manual(3).unwrap())
            .unwrap();
        assert_eq!(listed, info);

        // Overwriting bumps the generation and keeps a .prev backup.
        let (state, config) = state_with(124.5, 43);
        let info2 = mgr2.save_slot(3, &state, &config, &test_control()).unwrap();
        assert_eq!(info2.generation, 2);
        assert!(root.join("manual-03.json.prev").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn corrupt_slot_rejected_and_live_state_untouched() {
        let root = temp_root("corrupt");
        let mgr = SaveManager::new(&root);
        let (state, config) = state_with(7.0, 7);
        mgr.save_slot(4, &state, &config, &test_control()).unwrap();
        fs::write(root.join("manual-04.json"), "not json {{").unwrap();

        let (mut live, mut live_cfg) = state_with(999.0, 999);
        live_cfg.warp = 1000.0;
        live_cfg.paused = true;
        let mut live_control = test_control();
        live_control.show_hud = true;

        assert!(
            mgr.load_slot(4, &mut live, &mut live_cfg, &mut live_control)
                .is_err()
        );
        assert_eq!(live.world.sim_time_s, 999.0);
        assert_eq!(live.world.step_count, 999);
        assert_eq!(live_cfg.warp, 1000.0);
        assert!(live_cfg.paused);
        assert!(live_control.show_hud);

        // Missing slot is likewise an error, not a panic.
        assert!(
            mgr.load_slot(5, &mut live, &mut live_cfg, &mut live_control)
                .is_err()
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn corrupt_primary_falls_back_to_previous_generation() {
        let root = temp_root("prev-fallback");
        let mgr = SaveManager::new(&root);
        let (state, config) = state_with(1.0, 1);
        mgr.save_slot(5, &state, &config, &test_control()).unwrap();
        let (state, config) = state_with(2.0, 2);
        mgr.save_slot(5, &state, &config, &test_control()).unwrap();
        fs::write(root.join("manual-05.json"), "garbage").unwrap();

        let (mut live, mut live_cfg) = state_with(0.0, 0);
        let mut live_control = test_control();
        let info = mgr
            .load_slot(5, &mut live, &mut live_cfg, &mut live_control)
            .unwrap();
        assert_eq!(info.file, "manual-05.json.prev");
        assert_eq!(live.world.sim_time_s, 1.0);
        assert_eq!(live.world.step_count, 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn failed_capture_never_overwrites_good_save() {
        let root = temp_root("failed-capture");
        let mgr = SaveManager::new(&root);
        let (state, config) = state_with(3.0, 3);
        mgr.save_slot(6, &state, &config, &test_control()).unwrap();
        let good_bytes = fs::read(root.join("manual-06.json")).unwrap();
        let index_bytes = fs::read(root.join(INDEX_FILE_NAME)).unwrap();

        // Non-boundary world (unconsumed thrust) must be rejected
        // before any file is touched.
        let (mut bad, config) = state_with(4.0, 4);
        bad.world.bodies[0].external_accel = Vec3d::new(1.0, 0.0, 0.0);
        assert!(mgr.save_slot(6, &bad, &config, &test_control()).is_err());
        assert_eq!(fs::read(root.join("manual-06.json")).unwrap(), good_bytes);
        assert_eq!(fs::read(root.join(INDEX_FILE_NAME)).unwrap(), index_bytes);
        assert!(!root.join("manual-06.json.prev").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn delete_slot_removes_file_and_index_entry() {
        let root = temp_root("delete");
        let mgr = SaveManager::new(&root);
        let (state, config) = state_with(1.0, 1);
        mgr.save_slot(7, &state, &config, &test_control()).unwrap();
        let (state, config) = state_with(2.0, 2);
        mgr.save_slot(7, &state, &config, &test_control()).unwrap();
        assert!(root.join("manual-07.json.prev").exists());

        mgr.delete_slot(7).unwrap();
        assert!(!root.join("manual-07.json").exists());
        assert!(!root.join("manual-07.json.prev").exists());
        let listed = mgr
            .list_slots()
            .into_iter()
            .find(|s| s.id == SlotId::manual(7).unwrap())
            .unwrap();
        assert!(!listed.occupied);
        let index: Value =
            serde_json::from_str(&fs::read_to_string(root.join(INDEX_FILE_NAME)).unwrap()).unwrap();
        assert!(index["slots"].get("manual-07").is_none());
        // Deleting again is a no-op; loading a deleted slot errors.
        mgr.delete_slot(7).unwrap();
        let (mut live, mut live_cfg) = state_with(0.0, 0);
        let mut live_control = test_control();
        assert!(
            mgr.load_slot(7, &mut live, &mut live_cfg, &mut live_control)
                .is_err()
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn invalid_slot_numbers_rejected() {
        let root = temp_root("invalid");
        let mgr = SaveManager::new(&root);
        let (mut state, mut config) = state_with(1.0, 1);
        let control = test_control();
        assert!(
            mgr.save_slot(10, &state, &config, &control).is_err(),
            "autosave numbers are autosave()-only"
        );
        assert!(mgr.save_slot(99, &state, &config, &control).is_err());
        let mut live_control = test_control();
        assert!(
            mgr.load_slot(99, &mut state, &mut config, &mut live_control)
                .is_err()
        );
        assert!(mgr.delete_slot(99).is_err());
        assert!(!root.join("autosave-00.json").exists());
        let _ = fs::remove_dir_all(&root);
    }

    // -- Save thumbnails --------------------------------------------------

    fn png_dimensions(png: &[u8]) -> (u32, u32) {
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[12..16], b"IHDR");
        (
            u32::from_be_bytes(png[16..20].try_into().unwrap()),
            u32::from_be_bytes(png[20..24].try_into().unwrap()),
        )
    }

    struct BitReader<'a> {
        bytes: &'a [u8],
        byte_pos: usize,
        bit_buf: u32,
        bit_count: u32,
    }

    impl BitReader<'_> {
        fn read_bits(&mut self, count: u32) -> u32 {
            while self.bit_count < count {
                self.bit_buf |= (self.bytes[self.byte_pos] as u32) << self.bit_count;
                self.byte_pos += 1;
                self.bit_count += 8;
            }
            let value = self.bit_buf & ((1u32 << count) - 1);
            self.bit_buf >>= count;
            self.bit_count -= count;
            value
        }
        fn read_bit(&mut self) -> u32 {
            self.read_bits(1)
        }
    }

    /// Test-only decoder for the PNGs our encoder produces: filter 0
    /// scanlines in a single fixed-Huffman DEFLATE block.
    fn decode_png_rgb8(png: &[u8]) -> (u32, u32, Vec<u8>) {
        let mut pos = 8;
        let mut idat = Vec::new();
        let (mut width, mut height) = (0u32, 0u32);
        while pos + 8 <= png.len() {
            let len = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
            let kind = &png[pos + 4..pos + 8];
            let data = &png[pos + 8..pos + 8 + len];
            if kind == b"IHDR" {
                width = u32::from_be_bytes(data[0..4].try_into().unwrap());
                height = u32::from_be_bytes(data[4..8].try_into().unwrap());
                assert_eq!(data[8], 8, "8-bit depth");
                assert_eq!(data[9], 2, "RGB colour type");
            }
            if kind == b"IDAT" {
                idat.extend_from_slice(data);
            }
            if kind == b"IEND" {
                break;
            }
            pos += 12 + len;
        }
        assert_eq!(&idat[..2], &[0x78, 0x01]);
        let mut reader = BitReader {
            bytes: &idat[2..],
            byte_pos: 0,
            bit_buf: 0,
            bit_count: 0,
        };
        assert_eq!(reader.read_bit(), 1, "single final block");
        assert_eq!(reader.read_bits(2), 1, "fixed Huffman block");
        // Fixed literal/length table as (length, code) -> symbol.
        let mut literal_table = std::collections::HashMap::new();
        for sym in 0..=143u16 {
            literal_table.insert((8u32, 48u32 + sym as u32), sym);
        }
        for sym in 144..=255u16 {
            literal_table.insert((9u32, 400 + sym as u32 - 144), sym);
        }
        for sym in 256..=279u16 {
            literal_table.insert((7u32, sym as u32 - 256), sym);
        }
        for sym in 280..=287u16 {
            literal_table.insert((8u32, 192 + sym as u32 - 280), sym);
        }
        let decode = |reader: &mut BitReader<'_>,
                      table: &std::collections::HashMap<(u32, u32), u16>|
         -> u16 {
            let mut code = 0u32;
            for len in 1..=15 {
                code = (code << 1) | reader.read_bit();
                if let Some(&sym) = table.get(&(len, code)) {
                    return sym;
                }
            }
            panic!("invalid Huffman code");
        };
        let mut raw = Vec::new();
        loop {
            let sym = decode(&mut reader, &literal_table);
            if sym < 256 {
                raw.push(sym as u8);
            } else if sym == 256 {
                break;
            } else {
                let idx = (sym - 257) as usize;
                let mut length = LENGTH_BASES[idx];
                if LENGTH_EXTRA[idx] > 0 {
                    length += reader.read_bits(LENGTH_EXTRA[idx]) as usize;
                }
                let mut dist_table = std::collections::HashMap::new();
                for d in 0..30u16 {
                    dist_table.insert((5u32, d as u32), d);
                }
                let dist_code = decode(&mut reader, &dist_table) as usize;
                let mut dist = DIST_BASES[dist_code];
                if DIST_EXTRA[dist_code] > 0 {
                    dist += reader.read_bits(DIST_EXTRA[dist_code]) as usize;
                }
                let start = raw.len() - dist;
                for i in 0..length {
                    raw.push(raw[start + i]);
                }
            }
        }
        assert_eq!(raw.len(), height as usize * (1 + width as usize * 3));
        let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
        for y in 0..height as usize {
            let row = &raw[y * (1 + width as usize * 3)..(y + 1) * (1 + width as usize * 3)];
            assert_eq!(row[0], 0, "filter 0");
            rgb.extend_from_slice(&row[1..]);
        }
        (width, height, rgb)
    }

    fn test_image(data: Vec<u8>, width: u32, height: u32, format: TextureFormat) -> Image {
        Image::new(
            bevy::render::render_resource::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            bevy::render::render_resource::TextureDimension::D2,
            data,
            format,
            bevy::asset::RenderAssetUsages::default(),
        )
    }

    #[test]
    fn thumbnail_downscale_produces_320x180_rgb8() {
        // 1280x720 RGBA gradient: r grows with x, g with y.
        let mut data = Vec::with_capacity(1280 * 720 * 4);
        for y in 0..720u32 {
            for x in 0..1280u32 {
                data.extend_from_slice(&[(x * 255 / 1279) as u8, (y * 255 / 719) as u8, 128, 255]);
            }
        }
        let rgb = downscale_rgba8(
            &data,
            1280,
            720,
            4,
            false,
            THUMBNAIL_WIDTH,
            THUMBNAIL_HEIGHT,
        )
        .unwrap();
        assert_eq!(rgb.len(), 320 * 180 * 3);
        assert_eq!(&rgb[0..3], &[0, 0, 128]);
        let centre = ((90 * 320 + 160) * 3) as usize;
        assert!((rgb[centre] as i32 - 128).abs() <= 2);
        assert!((rgb[centre + 1] as i32 - 128).abs() <= 2);
        assert_eq!(rgb[centre + 2], 128);
        let last = ((179 * 320 + 319) * 3) as usize;
        assert!((rgb[last] as i32 - 255).abs() <= 1);
        assert!((rgb[last + 1] as i32 - 255).abs() <= 1);

        // Solid frame through the Bevy Image path: compresses well,
        // so it stays at 320x180 and round-trips byte-exact.
        let solid = vec![10u8, 200, 30, 255].repeat(640 * 360);
        let png =
            encode_thumbnail(&test_image(solid, 640, 360, TextureFormat::Rgba8UnormSrgb)).unwrap();
        assert_eq!(png_dimensions(&png), (320, 180));
        assert!(png.len() <= THUMBNAIL_MAX_BYTES);
        let (w, h, decoded) = decode_png_rgb8(&png);
        assert_eq!((w, h), (320, 180));
        assert!(decoded.chunks_exact(3).all(|p| p == [10, 200, 30]));

        // BGRA bytes are swapped back to RGB.
        let bgra = vec![30u8, 200, 10, 255].repeat(640 * 360); // B=30,G=200,R=10
        let png =
            encode_thumbnail(&test_image(bgra, 640, 360, TextureFormat::Bgra8UnormSrgb)).unwrap();
        let (_, _, decoded) = decode_png_rgb8(&png);
        assert!(decoded.chunks_exact(3).all(|p| p == [10, 200, 30]));

        // Float frames are rejected (degrade to thumbnail: null).
        let float_data: Vec<u8> = (0..16u32)
            .flat_map(|_| {
                [1.0f32, 0.5, 0.25, 1.0]
                    .iter()
                    .flat_map(|v| v.to_le_bytes())
            })
            .collect();
        assert!(
            encode_thumbnail(&test_image(float_data, 4, 4, TextureFormat::Rgba32Float)).is_none()
        );
        // Uninitialised image likewise (data: None). Construct via
        // `new_uninit`: `Image::new` with empty data trips its own
        // debug_assert before the test can exercise the None path.
        let empty = Image::new_uninit(
            bevy::render::render_resource::Extent3d {
                width: 4,
                height: 4,
                depth_or_array_layers: 1,
            },
            bevy::render::render_resource::TextureDimension::D2,
            TextureFormat::Rgba8Unorm,
            bevy::asset::RenderAssetUsages::default(),
        );
        assert!(encode_thumbnail(&empty).is_none());
    }

    #[test]
    fn thumbnail_over_budget_falls_back_then_drops() {
        // Deterministic pseudo-random frame: incompressible, so the
        // 320x180 encode exceeds 64 KiB and 160x90 must be used.
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut data = Vec::with_capacity(1280 * 720 * 4);
        for _ in 0..1280 * 720 * 4 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            data.push(state as u8);
        }
        let png = encode_thumbnail_pixels(&data, 1280, 720, 4, false).unwrap();
        assert_eq!(
            png_dimensions(&png),
            (THUMBNAIL_FALLBACK_WIDTH, THUMBNAIL_FALLBACK_HEIGHT)
        );
        assert!(
            png.len() <= THUMBNAIL_MAX_BYTES,
            "fallback must fit the budget: {}",
            png.len()
        );
        // A budget smaller than any real encode drops the thumbnail.
        assert!(
            encode_thumbnail_sized(
                &data,
                1280,
                720,
                4,
                false,
                THUMBNAIL_WIDTH,
                THUMBNAIL_HEIGHT,
                10
            )
            .is_none()
        );
        assert!(
            encode_thumbnail_sized(
                &data,
                1280,
                720,
                4,
                false,
                THUMBNAIL_FALLBACK_WIDTH,
                THUMBNAIL_FALLBACK_HEIGHT,
                1
            )
            .is_none()
        );
    }

    #[test]
    fn thumbnail_commit_patches_index_on_capture_success() {
        let root = temp_root("thumb-commit");
        let mgr = SaveManager::new(&root);
        let (state, config) = state_with(1.0, 1);
        let info = mgr.save_slot(1, &state, &config, &test_control()).unwrap();
        assert_eq!(info.generation, 1);
        assert_eq!(info.thumbnail, None);
        // A stray orphan from a superseded generation is pruned.
        fs::write(root.join("manual-01.g99.png"), b"stray").unwrap();
        let png = encode_png_rgb8(&[9, 8, 7, 1, 2, 3, 4, 5, 6, 7, 8, 9], 4, 1).unwrap();
        assert!(
            mgr.commit_thumbnail(info.id, info.generation, &png)
                .unwrap()
        );
        assert_eq!(fs::read(root.join("manual-01.g1.png")).unwrap(), png);
        assert!(!root.join("manual-01.g99.png").exists());
        let index: Value =
            serde_json::from_str(&fs::read_to_string(root.join(INDEX_FILE_NAME)).unwrap()).unwrap();
        assert_eq!(index["slots"]["manual-01"]["thumbnail"], "manual-01.g1.png");
        assert_eq!(
            index["slots"]["manual-01"]["previous_thumbnail"],
            Value::Null
        );
        let listed = mgr
            .list_slots()
            .into_iter()
            .find(|s| s.id == info.id)
            .unwrap();
        assert_eq!(listed.thumbnail, Some("manual-01.g1.png".to_owned()));
        // The save itself is untouched and still loads.
        let (mut live, mut live_cfg) = state_with(0.0, 0);
        let mut live_control = test_control();
        mgr.load_slot(1, &mut live, &mut live_cfg, &mut live_control)
            .unwrap();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn thumbnail_commit_rejects_stale_generation() {
        assert!(should_commit_thumbnail(2, Some(2), true));
        assert!(!should_commit_thumbnail(1, Some(2), true), "stale");
        assert!(!should_commit_thumbnail(2, None, true), "no index entry");
        assert!(!should_commit_thumbnail(2, Some(2), false), "snapshot gone");
        assert!(!should_commit_thumbnail(0, Some(0), true), "generation 0");
        let root = temp_root("thumb-stale");
        let mgr = SaveManager::new(&root);
        let png1 = encode_png_rgb8(&[1, 2, 3, 4, 5, 6], 2, 1).unwrap();
        let png2 = encode_png_rgb8(&[250, 240, 230, 220, 210, 200], 2, 1).unwrap();
        let (state, config) = state_with(1.0, 1);
        let info1 = mgr.save_slot(2, &state, &config, &test_control()).unwrap();
        assert!(
            mgr.commit_thumbnail(info1.id, info1.generation, &png1)
                .unwrap()
        );
        let (state, config) = state_with(2.0, 2);
        let info2 = mgr.save_slot(2, &state, &config, &test_control()).unwrap();
        assert_eq!(info2.generation, 2);
        // A late capture for generation 1 must not land after g2.
        assert!(
            !mgr.commit_thumbnail(info1.id, info1.generation, &png2)
                .unwrap()
        );
        assert_eq!(
            fs::read(root.join("manual-02.g1.png")).unwrap(),
            png1,
            "g1 file untouched"
        );
        assert!(
            mgr.commit_thumbnail(info2.id, info2.generation, &png2)
                .unwrap()
        );
        assert!(
            !mgr.commit_thumbnail(info1.id, info1.generation, &png1)
                .unwrap()
        );
        assert_eq!(
            fs::read(root.join("manual-02.g2.png")).unwrap(),
            png2,
            "g2 file untouched"
        );
        let listed = mgr
            .list_slots()
            .into_iter()
            .find(|s| s.id == info2.id)
            .unwrap();
        assert_eq!(listed.thumbnail, Some("manual-02.g2.png".to_owned()));
        assert_eq!(
            listed.previous_thumbnail,
            Some("manual-02.g1.png".to_owned())
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn save_completes_without_thumbnail_capture() {
        // Phase 1 is independent: no capture, valid save, no PNGs.
        let root = temp_root("thumb-phase1");
        let mgr = SaveManager::new(&root);
        let (state, config) = state_with(3.0, 30);
        let info = mgr.save_slot(3, &state, &config, &test_control()).unwrap();
        assert_eq!(info.thumbnail, None);
        assert_eq!(info.previous_thumbnail, None);
        let pngs: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".png"))
            .collect();
        assert!(pngs.is_empty(), "no capture -> no PNG files: {pngs:?}");
        let (mut live, mut live_cfg) = state_with(0.0, 0);
        let mut live_control = test_control();
        let loaded = mgr
            .load_slot(3, &mut live, &mut live_cfg, &mut live_control)
            .unwrap();
        assert_eq!(loaded.thumbnail, None);
        assert_eq!(live.world.sim_time_s, 3.0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn index_loads_without_thumbnail_field_and_save_shifts_thumbnail() {
        let root = temp_root("thumb-old-index");
        let mgr = SaveManager::new(&root);
        let png = encode_png_rgb8(&[7, 7, 7, 8, 8, 8], 2, 1).unwrap();
        let (state, config) = state_with(1.0, 1);
        let info1 = mgr.save_slot(4, &state, &config, &test_control()).unwrap();
        assert!(mgr.commit_thumbnail(info1.id, 1, &png).unwrap());
        let (state, config) = state_with(2.0, 2);
        let info2 = mgr.save_slot(4, &state, &config, &test_control()).unwrap();
        assert_eq!(info2.thumbnail, None);
        assert_eq!(
            info2.previous_thumbnail,
            Some("manual-04.g1.png".to_owned())
        );
        // Strip the thumbnail fields (pre-thumbnail index format):
        // the index must still load, with both fields None.
        let mut index: Value =
            serde_json::from_str(&fs::read_to_string(root.join(INDEX_FILE_NAME)).unwrap()).unwrap();
        index["slots"]["manual-04"]
            .as_object_mut()
            .unwrap()
            .remove("thumbnail");
        index["slots"]["manual-04"]
            .as_object_mut()
            .unwrap()
            .remove("previous_thumbnail");
        fs::write(
            root.join(INDEX_FILE_NAME),
            serde_json::to_string_pretty(&index).unwrap(),
        )
        .unwrap();
        let listed = SaveManager::new(&root)
            .list_slots()
            .into_iter()
            .find(|s| s.id == info2.id)
            .unwrap();
        assert!(listed.occupied);
        assert_eq!(listed.thumbnail, None);
        assert_eq!(listed.previous_thumbnail, None);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn write_atomic_bytes_roundtrip_and_failure_preserves() {
        let root = temp_root("atomic-bytes");
        let dest = root.join("manual-01.g1.png");
        write_atomic_bytes(&dest, b"first").unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"first");
        write_atomic_bytes(&dest, b"second").unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"second");
        // Missing parent directory: error, nothing created.
        let missing = root.join("no-such-dir").join("x.png");
        assert!(write_atomic_bytes(&missing, b"nope").is_err());
        assert!(!missing.exists());
        // Destination is a directory: error, directory untouched.
        let as_dir = root.join("blocked.png");
        fs::create_dir(&as_dir).unwrap();
        assert!(write_atomic_bytes(&as_dir, b"nope").is_err());
        assert!(as_dir.is_dir());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn delete_slot_removes_thumbnail_files() {
        let root = temp_root("thumb-delete");
        let mgr = SaveManager::new(&root);
        let png = encode_png_rgb8(&[3, 2, 1, 1, 2, 3], 2, 1).unwrap();
        let (state, config) = state_with(1.0, 1);
        let info = mgr.save_slot(5, &state, &config, &test_control()).unwrap();
        assert!(mgr.commit_thumbnail(info.id, 1, &png).unwrap());
        mgr.delete_slot(5).unwrap();
        assert!(!root.join("manual-05.g1.png").exists());
        assert!(!root.join("manual-05.json").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn load_fallback_reports_previous_thumbnail() {
        let root = temp_root("thumb-fallback");
        let mgr = SaveManager::new(&root);
        let png = encode_png_rgb8(&[11, 22, 33, 44, 55, 66], 2, 1).unwrap();
        let (state, config) = state_with(1.0, 1);
        let info1 = mgr.save_slot(6, &state, &config, &test_control()).unwrap();
        assert!(mgr.commit_thumbnail(info1.id, 1, &png).unwrap());
        let (state, config) = state_with(2.0, 2);
        mgr.save_slot(6, &state, &config, &test_control()).unwrap();
        fs::write(root.join("manual-06.json"), "garbage").unwrap();
        let (mut live, mut live_cfg) = state_with(0.0, 0);
        let mut live_control = test_control();
        let info = mgr
            .load_slot(6, &mut live, &mut live_cfg, &mut live_control)
            .unwrap();
        assert_eq!(info.file, "manual-06.json.prev");
        assert_eq!(info.previous_thumbnail, Some("manual-06.g1.png".to_owned()));
        assert_eq!(info.thumbnail, None);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn thumbnail_request_queue_dedupes() {
        let mut requests = ThumbnailRequests::default();
        let id = SlotId::manual(1).unwrap();
        request_thumbnail(&mut requests, id, 1);
        request_thumbnail(&mut requests, id, 1);
        request_thumbnail(&mut requests, id, 2);
        request_thumbnail(&mut requests, id, 0);
        assert_eq!(requests.queued(), 2);
        assert!(requests.in_flight().is_none());
    }
}
