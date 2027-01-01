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
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use bevy::prelude::*;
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
        let generation = index
            .slots
            .get(&id.key())
            .map(|m| m.generation)
            .unwrap_or(0);
        let dest = id.path(&self.root);
        match self.try_load_file(&dest, id, generation, state, config, control) {
            Ok(info) => Ok(info),
            Err(primary_err) => {
                let prev = id.previous_path(&self.root);
                if prev.exists() {
                    if let Ok(info) = self.try_load_file(
                        &prev,
                        id,
                        generation.saturating_sub(1),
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

    /// Delete a slot by class: primary file, `.prev` backup, and
    /// index entry. Missing slots are a no-op, not an error; other
    /// slots are never touched.
    pub fn delete_slot_id(&self, id: SlotId) -> Result<(), SnapshotError> {
        if !id.is_valid() {
            return Err(invalid_slot(format!("invalid slot id {id:?}")));
        }
        for path in [id.path(&self.root), id.previous_path(&self.root)] {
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
}
