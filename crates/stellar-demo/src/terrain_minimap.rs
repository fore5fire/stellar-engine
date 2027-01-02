//! Deterministic, presentation-only 16 x 16 terrain minimap.
//!
//! The map is a knowledge overlay, not a terrain renderer or a second biome
//! classifier. Callers must supply already scan-gated [`MinimapRecord`] values;
//! in particular, a loaded height grid, chunk, or LOD is deliberately not an
//! input. A Detailed record contains only the coarse class needed for its
//! uppercase symbol; the exact measured sample remains in the scan knowledge
//! model and is not serialized into this view.
//!
//! Patch coordinates are f64 metres with x east and y north. The patch is
//! `[-2048, 2048]` on both axes and each minimap cell is 256 m square. Rows in
//! [`MinimapView::rows`] run north to south (row zero is north), and columns
//! run west to east. Thus east is right and north is up in the ASCII view.
//!
//! Aggregation is deterministic and independent of input order. Records from
//! the current content version only are considered. Within one scan identity,
//! Detailed outranks Survey and a later completion step supersedes an earlier
//! one. At the winning stage, different classes from different scan identities
//! (or conflicting same-identity records at the same step) produce `!`; identical
//! knowledge shares a symbol. The player marker outranks the anchor marker if
//! both occupy one cell. Off-patch and non-finite positions never get clamped
//! into a cell.
//!
//! This module is intentionally not registered in `main.rs` yet. Its tests can
//! be run standalone with:
//! `rustc --edition 2024 --test crates/stellar-demo/src/terrain_minimap.rs`.

use std::cmp::Ordering;
use std::collections::BTreeMap;

/// Number of cells along each minimap axis.
pub const MINIMAP_SIZE: usize = 16;
/// Authored patch extent in metres.
pub const PATCH_SIZE_M: f64 = 4096.0;
/// Minimap cell extent in metres (256 m).
pub const CELL_SIZE_M: f64 = PATCH_SIZE_M / MINIMAP_SIZE as f64;
/// Distance from the patch origin to either patch edge in metres.
pub const PATCH_HALF_SIZE_M: f64 = PATCH_SIZE_M / 2.0;

pub const UNKNOWN_SYMBOL: char = '?';
pub const CONFLICT_SYMBOL: char = '!';
pub const PLAYER_SYMBOL: char = '*';
pub const ANCHOR_SYMBOL: char = 'A';

/// Coarse biome knowledge exposed by the minimap.
///
/// This is intentionally a presentation projection, not a replacement for the
/// shared biome classifier. Survey and Detailed records use the same class
/// projection but have different symbols.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CoarseClass {
    Vegetated,
    WetGround,
    Rock,
    Ice,
    Regolith,
}

impl CoarseClass {
    /// Lowercase symbol for a Survey hint.
    pub const fn survey_symbol(self) -> char {
        match self {
            Self::Vegetated => 'v',
            Self::WetGround => 'w',
            Self::Rock => 'r',
            Self::Ice => 'i',
            Self::Regolith => 's',
        }
    }

    /// Uppercase symbol for a handheld Detailed measurement.
    pub const fn detailed_symbol(self) -> char {
        match self {
            Self::Vegetated => 'V',
            Self::WetGround => 'W',
            Self::Rock => 'R',
            Self::Ice => 'I',
            Self::Regolith => 'S',
        }
    }

    /// Stable display name for readout adapters.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Vegetated => "VEGETATED",
            Self::WetGround => "WET_GROUND",
            Self::Rock => "ROCK",
            Self::Ice => "ICE",
            Self::Regolith => "REGOLITH",
        }
    }

    const fn rank(self) -> u8 {
        match self {
            Self::Vegetated => 0,
            Self::WetGround => 1,
            Self::Rock => 2,
            Self::Ice => 3,
            Self::Regolith => 4,
        }
    }
}

/// A point in patch-local tangent-plane coordinates, in metres.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PatchPoint {
    pub x_m: f64,
    pub y_m: f64,
}

impl PatchPoint {
    pub const fn new(x_m: f64, y_m: f64) -> Self {
        Self { x_m, y_m }
    }

    /// Whether this point is finite and inside the inclusive patch boundary.
    pub fn contains(self) -> bool {
        self.x_m.is_finite()
            && self.y_m.is_finite()
            && (-PATCH_HALF_SIZE_M..=PATCH_HALF_SIZE_M).contains(&self.x_m)
            && (-PATCH_HALF_SIZE_M..=PATCH_HALF_SIZE_M).contains(&self.y_m)
    }

    /// Resolve this point to a minimap cell without clamping outside points.
    ///
    /// The positive/east and positive/north outer edges are inclusive and map
    /// to the last cell. Internal edges belong to the cell on their positive
    /// side. Non-finite and outside points return `None`.
    pub fn cell(self) -> Option<Cell> {
        if !self.contains() {
            return None;
        }
        let column = axis_cell_index(self.x_m);
        let south_row = axis_cell_index(self.y_m);
        let row = MINIMAP_SIZE - 1 - south_row;
        Cell::new(row, column)
    }
}

/// A valid minimap cell. Row zero is north; column zero is west.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Cell {
    row: usize,
    column: usize,
}

impl Cell {
    /// Construct a cell, rejecting row/column values outside the 16 x 16 map.
    pub const fn new(row: usize, column: usize) -> Option<Self> {
        if row < MINIMAP_SIZE && column < MINIMAP_SIZE {
            Some(Self { row, column })
        } else {
            None
        }
    }

    pub const fn row(self) -> usize {
        self.row
    }

    pub const fn column(self) -> usize {
        self.column
    }

    /// Centre of this cell in patch coordinates.
    pub fn center(self) -> PatchPoint {
        let x_m = -PATCH_HALF_SIZE_M + (self.column as f64 + 0.5) * CELL_SIZE_M;
        let south_row = (MINIMAP_SIZE - 1 - self.row) as f64;
        let y_m = -PATCH_HALF_SIZE_M + (south_row + 0.5) * CELL_SIZE_M;
        PatchPoint::new(x_m, y_m)
    }

    /// Whether `point` resolves to this cell.
    pub fn contains(self, point: PatchPoint) -> bool {
        point.cell() == Some(self)
    }

    const fn index(self) -> usize {
        self.row * MINIMAP_SIZE + self.column
    }
}

fn axis_cell_index(value: f64) -> usize {
    // The containment check has already rejected outside and non-finite
    // values. The positive outer edge needs special handling because its
    // normalized coordinate is exactly 16 rather than a cell index.
    if value == PATCH_HALF_SIZE_M {
        return MINIMAP_SIZE - 1;
    }
    (((value + PATCH_HALF_SIZE_M) / CELL_SIZE_M).floor() as usize).min(MINIMAP_SIZE - 1)
}

/// Scan knowledge that can be shown on the minimap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MinimapKnowledge {
    /// A coarse Survey hint; displayed lowercase.
    Survey(CoarseClass),
    /// A handheld Detailed measurement; displayed uppercase.
    Detailed(CoarseClass),
}

impl MinimapKnowledge {
    pub const fn coarse_class(self) -> CoarseClass {
        match self {
            Self::Survey(class) | Self::Detailed(class) => class,
        }
    }

    pub const fn is_detailed(self) -> bool {
        matches!(self, Self::Detailed(_))
    }

    const fn stage_rank(self) -> u8 {
        match self {
            Self::Survey(_) => 0,
            Self::Detailed(_) => 1,
        }
    }

    pub const fn symbol(self) -> char {
        match self {
            Self::Survey(class) => class.survey_symbol(),
            Self::Detailed(class) => class.detailed_symbol(),
        }
    }
}

/// One coordinate-aware, scan-gated knowledge record.
///
/// `scan_id` is a stable scan identity, `completion_step` is the simulation
/// completion step, and `content_version` allows stale knowledge to be ignored.
/// No wall-clock time, frame count, RNG, or arrival order is consulted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MinimapRecord {
    pub scan_id: u64,
    pub completion_step: u64,
    pub content_version: u32,
    pub point: PatchPoint,
    pub knowledge: MinimapKnowledge,
}

impl MinimapRecord {
    pub const fn new(
        scan_id: u64,
        completion_step: u64,
        content_version: u32,
        point: PatchPoint,
        knowledge: MinimapKnowledge,
    ) -> Self {
        Self {
            scan_id,
            completion_step,
            content_version,
            point,
            knowledge,
        }
    }
}

/// Marker placement after f64 patch containment resolution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkerPlacement {
    OnPatch(Cell),
    OffPatch,
}

impl MarkerPlacement {
    pub fn from_point(point: PatchPoint) -> Self {
        point.cell().map_or(Self::OffPatch, Self::OnPatch)
    }

    pub const fn cell(self) -> Option<Cell> {
        match self {
            Self::OnPatch(cell) => Some(cell),
            Self::OffPatch => None,
        }
    }
}

/// Ephemeral minimap view model. It is not serializable and owns no terrain or
/// scan state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MinimapView {
    cells: [[char; MINIMAP_SIZE]; MINIMAP_SIZE],
    player: MarkerPlacement,
    anchor: MarkerPlacement,
}

impl MinimapView {
    /// Derive a view from scan knowledge and marker positions.
    pub fn build(
        records: &[MinimapRecord],
        current_content_version: u32,
        player: PatchPoint,
        anchor: PatchPoint,
    ) -> Self {
        build_minimap(records, current_content_version, player, anchor)
    }

    /// Rows are ordered north to south; each row is west to east.
    pub const fn rows(&self) -> &[[char; MINIMAP_SIZE]; MINIMAP_SIZE] {
        &self.cells
    }

    /// Look up a symbol by display row and column.
    pub fn symbol(&self, row: usize, column: usize) -> Option<char> {
        self.cells
            .get(row)
            .and_then(|cells| cells.get(column))
            .copied()
    }

    pub const fn player(&self) -> MarkerPlacement {
        self.player
    }

    pub const fn anchor(&self) -> MarkerPlacement {
        self.anchor
    }

    pub const fn player_cell(&self) -> Option<Cell> {
        self.player.cell()
    }

    pub const fn anchor_cell(&self) -> Option<Cell> {
        self.anchor.cell()
    }

    /// Status suitable for a separate HUD line.
    pub const fn status(&self) -> &'static str {
        if matches!(self.player, MarkerPlacement::OffPatch)
            || matches!(self.anchor, MarkerPlacement::OffPatch)
        {
            "OFF PATCH"
        } else {
            "ON PATCH"
        }
    }

    /// Sixteen north-to-south ASCII rows, with no trailing newline.
    pub fn ascii(&self) -> String {
        let mut output = String::with_capacity(MINIMAP_SIZE * (MINIMAP_SIZE + 1));
        for (row_index, row) in self.cells.iter().enumerate() {
            if row_index != 0 {
                output.push('\n');
            }
            for symbol in row {
                output.push(*symbol);
            }
        }
        output
    }

    /// ASCII map followed by its explicit patch status line.
    pub fn ascii_with_status(&self) -> String {
        format!("{}\n{}", self.ascii(), self.status())
    }
}

/// Build a deterministic minimap from current scan knowledge and markers.
///
/// Stale-version, off-patch, and non-finite records are ignored. No terrain
/// grid or classifier is consulted, so unscanned cells remain `?` regardless
/// of what terrain resources may be loaded elsewhere in the demo.
pub fn build_minimap(
    records: &[MinimapRecord],
    current_content_version: u32,
    player: PatchPoint,
    anchor: PatchPoint,
) -> MinimapView {
    // A fixed Vec-of-Vecs layout avoids HashMap iteration order entirely.
    let mut cell_records: Vec<Vec<MinimapRecord>> = (0..MINIMAP_SIZE * MINIMAP_SIZE)
        .map(|_| Vec::new())
        .collect();
    for &record in records {
        if record.content_version != current_content_version {
            continue;
        }
        let Some(cell) = record.point.cell() else {
            continue;
        };
        cell_records[cell.index()].push(record);
    }

    let mut cells = [[UNKNOWN_SYMBOL; MINIMAP_SIZE]; MINIMAP_SIZE];
    for (index, records) in cell_records.into_iter().enumerate() {
        if records.is_empty() {
            continue;
        }
        let row = index / MINIMAP_SIZE;
        let column = index % MINIMAP_SIZE;
        cells[row][column] = aggregate_cell(records);
    }

    let player = MarkerPlacement::from_point(player);
    let anchor = MarkerPlacement::from_point(anchor);
    let mut view = MinimapView {
        cells,
        player,
        anchor,
    };

    // Apply the anchor first so the live player marker has deterministic
    // priority when both markers occupy the same cell.
    if let MarkerPlacement::OnPatch(cell) = anchor {
        view.cells[cell.row][cell.column] = ANCHOR_SYMBOL;
    }
    if let MarkerPlacement::OnPatch(cell) = player {
        view.cells[cell.row][cell.column] = PLAYER_SYMBOL;
    }
    view
}

#[derive(Clone, Copy, Debug)]
struct SelectedRecord {
    record: MinimapRecord,
    conflict: bool,
}

/// Compare records by stable identity and simulation metadata, never by the
/// order in which a caller happened to provide them.
fn compare_records(a: &MinimapRecord, b: &MinimapRecord) -> Ordering {
    a.knowledge
        .stage_rank()
        .cmp(&b.knowledge.stage_rank())
        .then_with(|| a.completion_step.cmp(&b.completion_step))
        .then_with(|| a.scan_id.cmp(&b.scan_id))
        .then_with(|| {
            a.knowledge
                .coarse_class()
                .rank()
                .cmp(&b.knowledge.coarse_class().rank())
        })
        .then_with(|| a.point.x_m.to_bits().cmp(&b.point.x_m.to_bits()))
        .then_with(|| a.point.y_m.to_bits().cmp(&b.point.y_m.to_bits()))
}

/// Collapse repeated records from one scan identity before comparing separate
/// scans. Sorting makes the update/tie behavior independent of input order.
fn update_selected(current: &mut SelectedRecord, record: MinimapRecord) {
    let stage = record.knowledge.stage_rank();
    let current_stage = current.record.knowledge.stage_rank();
    if stage > current_stage
        || (stage == current_stage && record.completion_step > current.record.completion_step)
    {
        *current = SelectedRecord {
            record,
            conflict: false,
        };
    } else if stage == current_stage
        && record.completion_step == current.record.completion_step
        && record.knowledge != current.record.knowledge
    {
        current.conflict = true;
    }
}

fn aggregate_cell(mut records: Vec<MinimapRecord>) -> char {
    records.sort_by(compare_records);
    // BTreeMap gives stable scan-identity iteration without relying on a
    // hash table's randomized iteration order.
    let mut selected: BTreeMap<u64, SelectedRecord> = BTreeMap::new();
    for record in records {
        selected
            .entry(record.scan_id)
            .and_modify(|current| update_selected(current, record))
            .or_insert(SelectedRecord {
                record,
                conflict: false,
            });
    }

    // Detailed knowledge outranks Survey knowledge for the whole cell. Within
    // the winning stage, disagreement between scan identities is a conflict,
    // rather than an arbitrary choice based on arrival order.
    let detailed = selected
        .values()
        .any(|entry| entry.record.knowledge.is_detailed());
    let mut selected_class: Option<CoarseClass> = None;
    let mut conflict = false;
    for entry in selected
        .values()
        .filter(|entry| entry.record.knowledge.is_detailed() == detailed)
    {
        if entry.conflict {
            conflict = true;
        }
        let class = entry.record.knowledge.coarse_class();
        if let Some(previous) = selected_class {
            if previous != class {
                conflict = true;
            }
        } else {
            selected_class = Some(class);
        }
    }

    if conflict {
        CONFLICT_SYMBOL
    } else if let Some(class) = selected_class {
        if detailed {
            class.detailed_symbol()
        } else {
            class.survey_symbol()
        }
    } else {
        UNKNOWN_SYMBOL
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(row: usize, column: usize) -> Cell {
        Cell::new(row, column).unwrap()
    }

    fn record(
        scan_id: u64,
        completion_step: u64,
        content_version: u32,
        at: Cell,
        knowledge: MinimapKnowledge,
    ) -> MinimapRecord {
        MinimapRecord::new(
            scan_id,
            completion_step,
            content_version,
            at.center(),
            knowledge,
        )
    }

    fn off_patch_view(records: &[MinimapRecord]) -> MinimapView {
        build_minimap(
            records,
            7,
            PatchPoint::new(f64::NAN, 0.0),
            PatchPoint::new(f64::INFINITY, 0.0),
        )
    }

    #[test]
    fn minimap_symbols_cover_survey_and_detailed_classes() {
        let classes = [
            CoarseClass::Vegetated,
            CoarseClass::WetGround,
            CoarseClass::Rock,
            CoarseClass::Ice,
            CoarseClass::Regolith,
        ];
        let expected_survey = ['v', 'w', 'r', 'i', 's'];
        let expected_detailed = ['V', 'W', 'R', 'I', 'S'];
        let mut records = Vec::new();
        for (index, class) in classes.into_iter().enumerate() {
            records.push(record(
                index as u64 + 1,
                1,
                7,
                cell(0, index),
                MinimapKnowledge::Survey(class),
            ));
            records.push(record(
                index as u64 + 11,
                2,
                7,
                cell(1, index),
                MinimapKnowledge::Detailed(class),
            ));
            assert_eq!(class.survey_symbol(), expected_survey[index]);
            assert_eq!(class.detailed_symbol(), expected_detailed[index]);
        }

        let view = off_patch_view(&records);
        for (index, class) in classes.into_iter().enumerate() {
            assert_eq!(view.symbol(0, index), Some(expected_survey[index]));
            assert_eq!(view.symbol(1, index), Some(expected_detailed[index]));
            assert_eq!(
                class.label(),
                match class {
                    CoarseClass::Vegetated => "VEGETATED",
                    CoarseClass::WetGround => "WET_GROUND",
                    CoarseClass::Rock => "ROCK",
                    CoarseClass::Ice => "ICE",
                    CoarseClass::Regolith => "REGOLITH",
                }
            );
        }
    }

    #[test]
    fn minimap_orientation_boundaries_and_coordinate_roundtrip() {
        let corners = [
            (
                PatchPoint::new(-PATCH_HALF_SIZE_M, -PATCH_HALF_SIZE_M),
                cell(15, 0),
            ),
            (
                PatchPoint::new(-PATCH_HALF_SIZE_M, PATCH_HALF_SIZE_M),
                cell(0, 0),
            ),
            (
                PatchPoint::new(PATCH_HALF_SIZE_M, -PATCH_HALF_SIZE_M),
                cell(15, 15),
            ),
            (
                PatchPoint::new(PATCH_HALF_SIZE_M, PATCH_HALF_SIZE_M),
                cell(0, 15),
            ),
        ];
        for (point, expected) in corners {
            assert!(point.contains());
            assert_eq!(point.cell(), Some(expected));
        }

        // Every cell centre round-trips, including negative coordinates.
        for row in 0..MINIMAP_SIZE {
            for column in 0..MINIMAP_SIZE {
                let expected = cell(row, column);
                let center = expected.center();
                assert_eq!(center.cell(), Some(expected));
                assert!(expected.contains(center));
            }
        }

        // Internal edges belong to the positive-side cell; the outer positive
        // edges remain contained instead of producing an out-of-range index.
        let edge = PatchPoint::new(-PATCH_HALF_SIZE_M + CELL_SIZE_M, 0.0);
        assert_eq!(edge.cell().unwrap().column(), 1);
        let north_edge = PatchPoint::new(0.0, PATCH_HALF_SIZE_M - CELL_SIZE_M);
        assert_eq!(north_edge.cell().unwrap().row(), 0);
        assert_eq!(
            PatchPoint::new(PATCH_HALF_SIZE_M, 0.0)
                .cell()
                .unwrap()
                .column(),
            15
        );

        let west = PatchPoint::new(-1000.0, 0.0).cell().unwrap();
        let east = PatchPoint::new(1000.0, 0.0).cell().unwrap();
        let south = PatchPoint::new(0.0, -1000.0).cell().unwrap();
        let north = PatchPoint::new(0.0, 1000.0).cell().unwrap();
        assert!(east.column() > west.column());
        assert!(north.row() < south.row());

        for outside in [
            PatchPoint::new(-PATCH_HALF_SIZE_M - 0.001, 0.0),
            PatchPoint::new(PATCH_HALF_SIZE_M + 0.001, 0.0),
            PatchPoint::new(0.0, -PATCH_HALF_SIZE_M - 0.001),
            PatchPoint::new(0.0, PATCH_HALF_SIZE_M + 0.001),
            PatchPoint::new(f64::NAN, 0.0),
            PatchPoint::new(0.0, f64::INFINITY),
        ] {
            assert!(!outside.contains());
            assert_eq!(outside.cell(), None);
        }
    }

    #[test]
    fn minimap_markers_have_priority_and_off_patch_is_not_clamped() {
        let player_cell = cell(4, 4);
        let anchor_cell = cell(4, 5);
        let view = build_minimap(&[], 7, player_cell.center(), anchor_cell.center());
        assert_eq!(view.symbol(4, 4), Some(PLAYER_SYMBOL));
        assert_eq!(view.symbol(4, 5), Some(ANCHOR_SYMBOL));
        assert_eq!(view.status(), "ON PATCH");

        let same_cell = build_minimap(&[], 7, player_cell.center(), player_cell.center());
        assert_eq!(same_cell.symbol(4, 4), Some(PLAYER_SYMBOL));

        let outside = PatchPoint::new(PATCH_HALF_SIZE_M + 1.0, 0.0);
        let off_patch = build_minimap(&[], 7, outside, anchor_cell.center());
        assert_eq!(off_patch.player(), MarkerPlacement::OffPatch);
        assert_eq!(off_patch.player_cell(), None);
        assert_eq!(off_patch.status(), "OFF PATCH");
        assert!(
            !off_patch
                .rows()
                .iter()
                .flatten()
                .any(|symbol| *symbol == PLAYER_SYMBOL)
        );
        assert_eq!(off_patch.symbol(4, 5), Some(ANCHOR_SYMBOL));
        assert!(off_patch.ascii_with_status().ends_with("OFF PATCH"));
    }

    #[test]
    fn minimap_aggregation_is_deterministic_and_scan_gated() {
        let at = cell(8, 8);
        let survey = record(
            1,
            10,
            7,
            at,
            MinimapKnowledge::Survey(CoarseClass::Vegetated),
        );
        let detailed = record(2, 1, 7, at, MinimapKnowledge::Detailed(CoarseClass::Rock));
        let view = off_patch_view(&[survey, detailed]);
        assert_eq!(view.symbol(8, 8), Some('R'));

        let identical_a = record(
            3,
            4,
            7,
            at,
            MinimapKnowledge::Survey(CoarseClass::WetGround),
        );
        let identical_b = record(
            4,
            9,
            7,
            at,
            MinimapKnowledge::Survey(CoarseClass::WetGround),
        );
        assert_eq!(
            off_patch_view(&[identical_a, identical_b]).symbol(8, 8),
            Some('w')
        );

        let conflict_a = record(5, 4, 7, at, MinimapKnowledge::Survey(CoarseClass::Rock));
        let conflict_b = record(6, 4, 7, at, MinimapKnowledge::Survey(CoarseClass::Ice));
        assert_eq!(
            off_patch_view(&[conflict_a, conflict_b]).symbol(8, 8),
            Some('!')
        );

        // A later completion from the same scan identity supersedes its old
        // sample, while equal-step disagreement remains a visible conflict.
        let old = record(
            7,
            1,
            7,
            at,
            MinimapKnowledge::Survey(CoarseClass::Vegetated),
        );
        let new = record(7, 2, 7, at, MinimapKnowledge::Survey(CoarseClass::Rock));
        assert_eq!(off_patch_view(&[old, new]).symbol(8, 8), Some('r'));
        let tied_a = record(
            8,
            2,
            7,
            at,
            MinimapKnowledge::Survey(CoarseClass::Vegetated),
        );
        let tied_b = record(8, 2, 7, at, MinimapKnowledge::Survey(CoarseClass::Ice));
        assert_eq!(off_patch_view(&[tied_a, tied_b]).symbol(8, 8), Some('!'));

        let stale = record(9, 100, 6, at, MinimapKnowledge::Detailed(CoarseClass::Rock));
        assert_eq!(off_patch_view(&[stale]).symbol(8, 8), Some('?'));
        let current = record(10, 1, 7, at, MinimapKnowledge::Survey(CoarseClass::Ice));
        assert_eq!(off_patch_view(&[stale, current]).symbol(8, 8), Some('i'));

        let forward_records = vec![conflict_a, conflict_b, old, new, stale, current];
        let forward = off_patch_view(&forward_records);
        let mut reversed = forward_records.clone();
        reversed.reverse();
        assert_eq!(forward, off_patch_view(&reversed));
        assert_eq!(forward, off_patch_view(&forward_records));
    }

    #[test]
    fn minimap_does_not_reveal_loaded_grid() {
        // There is intentionally no Heightfield/chunk/LOD input to this pure
        // view builder. With no scan knowledge, loaded terrain cannot reveal a
        // biome, even if such resources are loaded by the surrounding demo.
        let view = off_patch_view(&[]);
        for row in view.rows() {
            assert!(row.iter().all(|symbol| *symbol == UNKNOWN_SYMBOL));
        }
        assert_eq!(view.ascii().lines().count(), MINIMAP_SIZE);
        assert!(view.ascii().lines().all(|line| line.len() == MINIMAP_SIZE));
        assert_eq!(view.status(), "OFF PATCH");
    }

    #[test]
    fn off_patch_records_do_not_create_knowledge() {
        let outside = MinimapRecord::new(
            1,
            1,
            7,
            PatchPoint::new(PATCH_HALF_SIZE_M + 1.0, 0.0),
            MinimapKnowledge::Detailed(CoarseClass::Rock),
        );
        let view = off_patch_view(&[outside]);
        assert!(view.rows().iter().flatten().all(|symbol| *symbol == '?'));
    }
}
