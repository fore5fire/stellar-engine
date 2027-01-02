//! Pure, data-driven quest and dialogue definitions.
//!
//! This module deliberately has no Bevy, I/O, or serialization dependency.
//! Definitions are immutable inputs to [`QuestManager`]; all mutable progress
//! lives in [`QuestRuntime`]. Effects are applied to a cloned runtime and are
//! committed only after every effect succeeds.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// The legal high-level states of a quest instance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum QuestState {
    #[default]
    Unavailable,
    Offered,
    Active,
    Complete,
    Failed,
}

/// Numeric comparison used by condition leaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Comparison {
    Eq,
    Ne,
    Lt,
    Lte,
    Gte,
    Gt,
}

impl Comparison {
    fn compare_i64(self, actual: i64, expected: i64) -> bool {
        match self {
            Self::Eq => actual == expected,
            Self::Ne => actual != expected,
            Self::Lt => actual < expected,
            Self::Lte => actual <= expected,
            Self::Gte => actual >= expected,
            Self::Gt => actual > expected,
        }
    }
}

/// A closed set of predicates. There is intentionally no expression language.
#[derive(Clone, Debug, PartialEq)]
pub enum Condition {
    All(Vec<Condition>),
    Any(Vec<Condition>),
    Not(Box<Condition>),
    Flag {
        name: String,
        value: bool,
    },
    Var {
        name: String,
        comparison: Comparison,
        value: i64,
    },
    Quest {
        quest: String,
        state: QuestState,
    },
    QuestStage {
        quest: String,
        comparison: Comparison,
        value: i64,
    },
    HasQuest(String),
    Reputation {
        faction: String,
        comparison: Comparison,
        value: i32,
    },
    /// The faction manager supplies the derived band in [`WorldFacts`].
    FactionBand {
        faction: String,
        bands: Vec<String>,
    },
    NpcAffinity {
        npc: String,
        comparison: Comparison,
        value: i32,
    },
    HasItem {
        item: String,
        count: u64,
    },
    DockedAny,
    DockedWith(String),
    Near {
        target: String,
        within_m: f64,
    },
    ScanStage {
        target: String,
        comparison: Comparison,
        value: u8,
    },
}

/// External facts needed by conditions which are not quest state.
///
/// These are snapshots supplied by adapters, not physics objects. Distances
/// are f64 physics-space metres; faction bands are derived by the faction
/// manager rather than stored as reputation state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorldFacts {
    pub docked_with: Option<String>,
    pub distances_m: BTreeMap<String, f64>,
    pub scan_stages: BTreeMap<String, u8>,
    pub faction_bands: BTreeMap<String, String>,
}

/// Mutable quest, variable, reputation, and inventory state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuestRuntime {
    pub quests: BTreeMap<String, QuestInstance>,
    pub flags: BTreeMap<String, bool>,
    pub variables: BTreeMap<String, i64>,
    pub reputation: BTreeMap<String, i32>,
    pub npc_affinity: BTreeMap<String, i32>,
    pub inventory: BTreeMap<String, u64>,
    pub credits: i64,
}

impl QuestRuntime {
    pub fn quest_state(&self, quest: &str) -> QuestState {
        self.quests
            .get(quest)
            .map(|instance| instance.state)
            .unwrap_or(QuestState::Unavailable)
    }

    /// Returns the current stage, or `-1` when the quest has not started.
    pub fn quest_stage(&self, quest: &str) -> i64 {
        self.quests
            .get(quest)
            .and_then(|instance| instance.stage_index)
            .map(|stage| stage as i64)
            .unwrap_or(-1)
    }
}

/// Saved/instance state, separate from the immutable [`QuestDef`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestInstance {
    pub state: QuestState,
    pub stage_index: Option<usize>,
    pub objective_progress: BTreeMap<String, u64>,
}

impl QuestInstance {
    pub fn unavailable() -> Self {
        Self {
            state: QuestState::Unavailable,
            stage_index: None,
            objective_progress: BTreeMap::new(),
        }
    }
}

/// A quest objective. Objective ids must be unique within a quest because
/// progress is keyed by id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Objective {
    pub id: String,
    pub kind: ObjectiveKind,
}

impl Objective {
    pub fn new(id: impl Into<String>, kind: ObjectiveKind) -> Self {
        Self {
            id: id.into(),
            kind,
        }
    }

    fn required_count(&self) -> u64 {
        match self.kind {
            ObjectiveKind::Flag { .. } | ObjectiveKind::Dock { .. } => 1,
            ObjectiveKind::Mine { count, .. } | ObjectiveKind::Deliver { count, .. } => count,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ObjectiveKind {
    Flag {
        flag: String,
    },
    Dock {
        target: String,
    },
    Mine {
        resource: String,
        count: u64,
    },
    Deliver {
        item: String,
        count: u64,
        consume: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestStage {
    pub id: String,
    pub objectives: Vec<Objective>,
}

impl QuestStage {
    pub fn new(id: impl Into<String>, objectives: Vec<Objective>) -> Self {
        Self {
            id: id.into(),
            objectives,
        }
    }
}

/// Immutable quest content.
#[derive(Clone, Debug, PartialEq)]
pub struct QuestDef {
    pub id: String,
    pub title: String,
    pub prerequisites: Vec<Condition>,
    pub stages: Vec<QuestStage>,
    pub rewards: Vec<Effect>,
    pub on_complete: Vec<Effect>,
    pub on_fail: Vec<Effect>,
    pub repeatable: bool,
}

impl QuestDef {
    pub fn new(id: impl Into<String>, title: impl Into<String>, stages: Vec<QuestStage>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            prerequisites: Vec::new(),
            stages,
            rewards: Vec::new(),
            on_complete: Vec::new(),
            on_fail: Vec::new(),
            repeatable: false,
        }
    }
}

/// An input event which can advance event-counted objectives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuestEvent {
    Flag(String),
    Dock(String),
    Mine {
        resource: String,
        amount: u64,
    },
    /// Attempt to deliver `count` units of `item` from inventory.
    Deliver {
        item: String,
        count: u64,
    },
}

/// An effect with an optional debugging/trace id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Effect {
    pub id: Option<String>,
    pub kind: EffectKind,
}

impl Effect {
    pub fn new(kind: EffectKind) -> Self {
        Self { id: None, kind }
    }

    pub fn with_id(id: impl Into<String>, kind: EffectKind) -> Self {
        Self {
            id: Some(id.into()),
            kind,
        }
    }
}

/// The closed effect operation set. `Effect` supplies the optional id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EffectKind {
    SetFlag { name: String, value: bool },
    SetVar { name: String, value: i64 },
    AddVar { name: String, delta: i64 },
    Reputation { faction: String, delta: i32 },
    NpcAffinity { npc: String, delta: i32 },
    Quest { quest: String, action: QuestAction },
    QuestStage { quest: String, advance: bool },
    GiveItem { item: String, count: u64 },
    GrantItem { item: String, count: u64 },
    GrantCredits { amount: i64 },
    PlayAnimation { speaker: String, clip: String },
    SpawnMessage { message: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuestAction {
    Offer,
    Accept,
    Decline,
    Complete,
    Fail,
    Reset,
    /// Offer-and-accept sugar, or accept an already offered quest.
    Start,
}

/// Outputs which cannot be represented as scalar runtime state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EffectBatch {
    pub animations: Vec<AnimationRequest>,
    pub messages: Vec<String>,
    /// Illegal quest transitions are deterministic no-ops with a warning.
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnimationRequest {
    pub speaker: String,
    pub clip: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EffectError {
    UnknownQuest(String),
    NoStages(String),
    StageOutOfBounds(String),
    InvalidCount(String),
    Overflow(String),
}

impl fmt::Display for EffectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownQuest(id) => write!(f, "unknown quest '{id}'"),
            Self::NoStages(id) => write!(f, "quest '{id}' has no stages"),
            Self::StageOutOfBounds(id) => write!(f, "quest '{id}' has an invalid stage index"),
            Self::InvalidCount(id) => write!(f, "effect for '{id}' requires a positive count"),
            Self::Overflow(id) => write!(f, "effect for '{id}' overflowed integer state"),
        }
    }
}

impl std::error::Error for EffectError {}

/// A line node. Presentation fields are opaque keys, never loaded here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineNode {
    pub speaker: String,
    pub text: String,
    pub next: String,
    pub audio: Option<String>,
    pub viseme_track: Option<String>,
    pub animation: Option<String>,
    pub portrait: Option<String>,
    pub auto_advance_ms: Option<u64>,
}

impl LineNode {
    pub fn new(
        speaker: impl Into<String>,
        text: impl Into<String>,
        next: impl Into<String>,
    ) -> Self {
        Self {
            speaker: speaker.into(),
            text: text.into(),
            next: next.into(),
            audio: None,
            viseme_track: None,
            animation: None,
            portrait: None,
            auto_advance_ms: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChoiceStyle {
    #[default]
    Normal,
    Disabled,
    Hidden,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub id: String,
    pub text: String,
    pub to: String,
    pub condition: Option<Condition>,
    pub style: ChoiceStyle,
    pub disabled_reason: Option<String>,
    pub effects: Vec<Effect>,
}

impl Choice {
    pub fn new(id: impl Into<String>, text: impl Into<String>, to: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
            to: to.into(),
            condition: None,
            style: ChoiceStyle::Normal,
            disabled_reason: None,
            effects: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChoiceNode {
    pub choices: Vec<Choice>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BranchArm {
    pub condition: Condition,
    pub to: String,
}

impl BranchArm {
    pub fn new(condition: Condition, to: impl Into<String>) -> Self {
        Self {
            condition,
            to: to.into(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BranchNode {
    pub arms: Vec<BranchArm>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectNode {
    pub id: String,
    pub effects: Vec<Effect>,
    pub next: String,
}

impl EffectNode {
    pub fn new(id: impl Into<String>, effects: Vec<Effect>, next: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            effects,
            next: next.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndNode {
    pub end_id: String,
}

impl EndNode {
    pub fn new(end_id: impl Into<String>) -> Self {
        Self {
            end_id: end_id.into(),
        }
    }
}

/// Exactly one node kind, plus the common guard/effect fields.
#[derive(Clone, Debug, PartialEq)]
pub enum NodeKind {
    Line(LineNode),
    Choice(ChoiceNode),
    Branch(BranchNode),
    Effect(EffectNode),
    End(EndNode),
}

#[derive(Clone, Debug, PartialEq)]
pub struct DialogueNode {
    pub kind: NodeKind,
    pub guard: Option<Condition>,
    pub on_enter: Vec<Effect>,
    pub on_exit: Vec<Effect>,
    /// Used by a failed guard; branch and choice validation require it where
    /// the schema requires a fallback.
    pub fallback: Option<String>,
    pub no_exit_on_cancel: bool,
}

impl DialogueNode {
    pub fn new(kind: NodeKind) -> Self {
        Self {
            kind,
            guard: None,
            on_enter: Vec::new(),
            on_exit: Vec::new(),
            fallback: None,
            no_exit_on_cancel: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DialogueTree {
    pub id: String,
    pub entry: String,
    pub nodes: BTreeMap<String, DialogueNode>,
}

impl DialogueTree {
    pub fn new(
        id: impl Into<String>,
        entry: impl Into<String>,
        nodes: BTreeMap<String, DialogueNode>,
    ) -> Self {
        Self {
            id: id.into(),
            entry: entry.into(),
            nodes,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationError {
    pub path: String,
    pub message: String,
}

impl ValidationError {
    fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path, self.message)
    }
}

impl std::error::Error for ValidationError {}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ValidationReport {
    pub errors: Vec<ValidationError>,
    pub warnings: Vec<ValidationError>,
}

impl ValidationReport {
    pub fn is_valid(&self) -> bool {
        self.errors.is_empty()
    }

    fn error(&mut self, path: impl Into<String>, message: impl Into<String>) {
        self.errors.push(ValidationError::new(path, message));
    }

    fn extend(&mut self, other: ValidationReport) {
        self.errors.extend(other.errors);
        self.warnings.extend(other.warnings);
    }
}

fn register_id(
    id: &str,
    path: &str,
    label: &str,
    seen: &mut BTreeMap<String, String>,
    report: &mut ValidationReport,
) {
    if id.is_empty() {
        report.error(path, format!("{label} must not be empty"));
    } else if let Some(previous) = seen.get(id) {
        report.error(
            path,
            format!("duplicate {label} '{id}' (first declared at {previous})"),
        );
    } else {
        seen.insert(id.to_string(), path.to_string());
    }
}

fn validate_condition(condition: &Condition, path: &str, report: &mut ValidationReport) {
    match condition {
        Condition::All(conditions) | Condition::Any(conditions) => {
            for (index, condition) in conditions.iter().enumerate() {
                validate_condition(condition, &format!("{path}[{index}]"), report);
            }
        }
        Condition::Not(condition) => validate_condition(condition, &format!("{path}.not"), report),
        Condition::HasItem { count, .. } if *count == 0 => {
            report.error(path, "has_item count must be positive");
        }
        Condition::Near { within_m, .. } if !within_m.is_finite() || *within_m <= 0.0 => {
            report.error(path, "near within_m must be finite and positive");
        }
        Condition::ScanStage { value, .. } if *value > 3 => {
            report.error(path, "scan_stage value must be in 0..=3");
        }
        _ => {}
    }
}

fn validate_effect(effect: &Effect, path: &str, report: &mut ValidationReport) {
    if let Some(id) = &effect.id {
        // The caller owns the id namespace; this helper only checks empty ids.
        if id.is_empty() {
            report.error(path, "effect id must not be empty");
        }
    }
    match &effect.kind {
        EffectKind::GiveItem { count, .. } | EffectKind::GrantItem { count, .. } if *count == 0 => {
            report.error(path, "item count must be positive");
        }
        _ => {}
    }
}

/// Validate graph shape, references, and effect/choice id uniqueness.
pub fn validate_dialogue(tree: &DialogueTree) -> ValidationReport {
    let mut report = ValidationReport::default();
    if tree.id.is_empty() {
        report.error("dialogue.id", "tree id must not be empty");
    }
    if tree.entry.is_empty() {
        report.error("dialogue.entry", "entry must not be empty");
    } else if !tree.nodes.contains_key(&tree.entry) {
        report.error(
            "dialogue.entry",
            format!("entry references missing node '{}'", tree.entry),
        );
    }

    let mut adjacency: BTreeMap<String, Vec<String>> = tree
        .nodes
        .keys()
        .map(|id| (id.clone(), Vec::new()))
        .collect();
    let mut effect_ids = BTreeMap::new();

    for (node_id, node) in &tree.nodes {
        let node_path = format!("dialogue.nodes.{node_id}");
        if let Some(guard) = &node.guard {
            validate_condition(guard, &format!("{node_path}.if"), &mut report);
        }
        for (field, effects) in [("on_enter", &node.on_enter), ("on_exit", &node.on_exit)] {
            for (index, effect) in effects.iter().enumerate() {
                let path = format!("{node_path}.{field}[{index}]");
                if let Some(id) = &effect.id {
                    register_id(id, &path, "effect id", &mut effect_ids, &mut report);
                }
                validate_effect(effect, &path, &mut report);
            }
        }

        if !matches!(node.kind, NodeKind::End(_)) {
            if let Some(fallback) = &node.fallback {
                let path = format!("{node_path}.fallback");
                if fallback.is_empty() {
                    report.error(path, "fallback must not be empty");
                } else {
                    if !tree.nodes.contains_key(fallback) {
                        report.error(
                            path,
                            format!("fallback references missing node '{fallback}'"),
                        );
                    } else {
                        adjacency
                            .get_mut(node_id)
                            .expect("node adjacency exists")
                            .push(fallback.clone());
                    }
                }
            }
        }

        match &node.kind {
            NodeKind::Line(line) => {
                let path = format!("{node_path}.next");
                if line.next.is_empty() {
                    report.error(path, "line requires next");
                } else if !tree.nodes.contains_key(&line.next) {
                    report.error(
                        path,
                        format!("next references missing node '{}'", line.next),
                    );
                } else {
                    adjacency
                        .get_mut(node_id)
                        .expect("node adjacency exists")
                        .push(line.next.clone());
                }
            }
            NodeKind::Choice(choice) => {
                let path = format!("{node_path}.choices");
                if choice.choices.is_empty() {
                    report.error(&path, "choice node requires at least one choice");
                }
                let mut choice_ids = BTreeSet::new();
                for (index, choice) in choice.choices.iter().enumerate() {
                    let choice_path = format!("{path}[{index}]");
                    if choice.id.is_empty() {
                        report.error(format!("{choice_path}.id"), "choice id must not be empty");
                    } else if !choice_ids.insert(choice.id.clone()) {
                        report.error(
                            format!("{choice_path}.id"),
                            format!("duplicate choice id '{}'", choice.id),
                        );
                    }
                    if choice.to.is_empty() {
                        report.error(format!("{choice_path}.to"), "choice requires a target node");
                    } else if !tree.nodes.contains_key(&choice.to) {
                        report.error(
                            format!("{choice_path}.to"),
                            format!("choice references missing node '{}'", choice.to),
                        );
                    } else {
                        adjacency
                            .get_mut(node_id)
                            .expect("node adjacency exists")
                            .push(choice.to.clone());
                    }
                    if let Some(condition) = &choice.condition {
                        validate_condition(condition, &format!("{choice_path}.if"), &mut report);
                    }
                    for (effect_index, effect) in choice.effects.iter().enumerate() {
                        let effect_path = format!("{choice_path}.effects[{effect_index}]");
                        if let Some(id) = &effect.id {
                            register_id(
                                id,
                                &effect_path,
                                "effect id",
                                &mut effect_ids,
                                &mut report,
                            );
                        }
                        validate_effect(effect, &effect_path, &mut report);
                    }
                }
                if choice
                    .choices
                    .iter()
                    .all(|choice| choice.condition.is_some())
                    && node.fallback.is_none()
                {
                    report.error(
                        node_path.clone(),
                        "choice node needs an unguarded choice or a fallback",
                    );
                }
            }
            NodeKind::Branch(branch) => {
                if branch.arms.is_empty() {
                    report.error(
                        format!("{node_path}.arms"),
                        "branch requires at least one arm",
                    );
                }
                if node.fallback.as_deref().unwrap_or("").is_empty() {
                    report.error(
                        format!("{node_path}.fallback"),
                        "branch requires a fallback",
                    );
                }
                for (index, arm) in branch.arms.iter().enumerate() {
                    let path = format!("{node_path}.arms[{index}]");
                    validate_condition(&arm.condition, &format!("{path}.if"), &mut report);
                    if arm.to.is_empty() {
                        report.error(format!("{path}.to"), "branch arm requires a target");
                    } else if !tree.nodes.contains_key(&arm.to) {
                        report.error(
                            format!("{path}.to"),
                            format!("branch arm references missing node '{}'", arm.to),
                        );
                    } else {
                        adjacency
                            .get_mut(node_id)
                            .expect("node adjacency exists")
                            .push(arm.to.clone());
                    }
                }
            }
            NodeKind::Effect(effect_node) => {
                register_id(
                    &effect_node.id,
                    &format!("{node_path}.id"),
                    "effect id",
                    &mut effect_ids,
                    &mut report,
                );
                if effect_node.effects.is_empty() {
                    report.error(
                        format!("{node_path}.effects"),
                        "effect node requires at least one effect",
                    );
                }
                for (index, effect) in effect_node.effects.iter().enumerate() {
                    let path = format!("{node_path}.effects[{index}]");
                    if let Some(id) = &effect.id {
                        register_id(id, &path, "effect id", &mut effect_ids, &mut report);
                    }
                    validate_effect(effect, &path, &mut report);
                }
                let path = format!("{node_path}.next");
                if effect_node.next.is_empty() {
                    report.error(path, "effect node requires next");
                } else if !tree.nodes.contains_key(&effect_node.next) {
                    report.error(
                        path,
                        format!("next references missing node '{}'", effect_node.next),
                    );
                } else {
                    adjacency
                        .get_mut(node_id)
                        .expect("node adjacency exists")
                        .push(effect_node.next.clone());
                }
            }
            NodeKind::End(end) => {
                if end.end_id.is_empty() {
                    report.error(format!("{node_path}.end_id"), "end_id must not be empty");
                }
                if node.fallback.is_some() {
                    report.error(
                        format!("{node_path}.fallback"),
                        "end node cannot have a fallback",
                    );
                }
            }
        }
    }

    // Reachability is computed over all edges, including guarded edges.
    let mut reachable = BTreeSet::new();
    if tree.nodes.contains_key(&tree.entry) {
        let mut stack = vec![tree.entry.clone()];
        while let Some(node_id) = stack.pop() {
            if reachable.insert(node_id.clone()) {
                if let Some(edges) = adjacency.get(&node_id) {
                    stack.extend(edges.iter().cloned());
                }
            }
        }
    }
    for node_id in tree.nodes.keys() {
        if !reachable.contains(node_id) {
            report.error(
                format!("dialogue.nodes.{node_id}"),
                "node is unreachable from entry",
            );
        }
    }

    // A node with no path to an end is a dead end or a dead cycle. This also
    // catches cycles which have no exit, while allowing cycles with an exit.
    let mut can_reach_end: BTreeSet<String> = tree
        .nodes
        .iter()
        .filter(|(_, node)| matches!(node.kind, NodeKind::End(_)))
        .map(|(id, _)| id.clone())
        .collect();
    loop {
        let mut changed = false;
        for (node_id, edges) in &adjacency {
            if can_reach_end.contains(node_id) {
                continue;
            }
            if edges.iter().any(|next| can_reach_end.contains(next)) {
                can_reach_end.insert(node_id.clone());
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    for (node_id, node) in &tree.nodes {
        if matches!(node.kind, NodeKind::End(_)) {
            continue;
        }
        if adjacency.get(node_id).is_some_and(Vec::is_empty) {
            report.error(
                format!("dialogue.nodes.{node_id}"),
                "non-end node has no outgoing edge",
            );
        }
        if !can_reach_end.contains(node_id) {
            report.error(
                format!("dialogue.nodes.{node_id}"),
                "node has no path to an end (dead end or dead cycle)",
            );
        }
    }

    report
}

/// Validate one quest definition, including stage/objective ids and counts.
pub fn validate_quest(def: &QuestDef) -> ValidationReport {
    let mut report = ValidationReport::default();
    if def.id.is_empty() {
        report.error("quest.id", "quest id must not be empty");
    }
    if def.stages.is_empty() {
        report.error("quest.stages", "quest requires at least one stage");
    }
    let mut stage_ids = BTreeSet::new();
    let mut objective_ids = BTreeSet::new();
    for (stage_index, stage) in def.stages.iter().enumerate() {
        let stage_path = format!("quest.stages[{stage_index}]");
        if stage.id.is_empty() {
            report.error(format!("{stage_path}.id"), "stage id must not be empty");
        } else if !stage_ids.insert(stage.id.clone()) {
            report.error(
                format!("{stage_path}.id"),
                format!("duplicate stage id '{}'", stage.id),
            );
        }
        if stage.objectives.is_empty() {
            report.error(
                format!("{stage_path}.objectives"),
                "stage requires at least one objective",
            );
        }
        for (objective_index, objective) in stage.objectives.iter().enumerate() {
            let path = format!("{stage_path}.objectives[{objective_index}]");
            if objective.id.is_empty() {
                report.error(format!("{path}.id"), "objective id must not be empty");
            } else if !objective_ids.insert(objective.id.clone()) {
                report.error(
                    format!("{path}.id"),
                    format!("duplicate objective id '{}'", objective.id),
                );
            }
            match objective.kind {
                ObjectiveKind::Mine { count, .. } | ObjectiveKind::Deliver { count, .. }
                    if count == 0 =>
                {
                    report.error(path, "objective count must be positive");
                }
                _ => {}
            }
        }
    }
    for condition in &def.prerequisites {
        validate_condition(condition, "quest.prerequisites", &mut report);
    }
    let mut effect_ids = BTreeMap::new();
    for (field, effects) in [
        ("rewards", &def.rewards),
        ("on_complete", &def.on_complete),
        ("on_fail", &def.on_fail),
    ] {
        for (index, effect) in effects.iter().enumerate() {
            let path = format!("quest.{field}[{index}]");
            if let Some(id) = &effect.id {
                register_id(id, &path, "effect id", &mut effect_ids, &mut report);
            }
            validate_effect(effect, &path, &mut report);
        }
    }
    report
}

fn evaluate_condition_in_state(
    state: &QuestRuntime,
    condition: &Condition,
    facts: &WorldFacts,
) -> bool {
    match condition {
        Condition::All(conditions) => conditions
            .iter()
            .all(|condition| evaluate_condition_in_state(state, condition, facts)),
        Condition::Any(conditions) => conditions
            .iter()
            .any(|condition| evaluate_condition_in_state(state, condition, facts)),
        Condition::Not(condition) => !evaluate_condition_in_state(state, condition, facts),
        Condition::Flag { name, value } => {
            state.flags.get(name).copied().unwrap_or(false) == *value
        }
        Condition::Var {
            name,
            comparison,
            value,
        } => comparison.compare_i64(state.variables.get(name).copied().unwrap_or(0), *value),
        Condition::Quest {
            quest,
            state: expected,
        } => state.quest_state(quest) == *expected,
        Condition::QuestStage {
            quest,
            comparison,
            value,
        } => comparison.compare_i64(state.quest_stage(quest), *value),
        Condition::HasQuest(quest) => matches!(
            state.quest_state(quest),
            QuestState::Offered | QuestState::Active
        ),
        Condition::Reputation {
            faction,
            comparison,
            value,
        } => comparison.compare_i64(
            i64::from(state.reputation.get(faction).copied().unwrap_or(0)),
            i64::from(*value),
        ),
        Condition::FactionBand { faction, bands } => facts
            .faction_bands
            .get(faction)
            .is_some_and(|band| bands.contains(band)),
        Condition::NpcAffinity {
            npc,
            comparison,
            value,
        } => comparison.compare_i64(
            i64::from(state.npc_affinity.get(npc).copied().unwrap_or(0)),
            i64::from(*value),
        ),
        Condition::HasItem { item, count } => {
            state.inventory.get(item).copied().unwrap_or(0) >= *count
        }
        Condition::DockedAny => facts.docked_with.is_some(),
        Condition::DockedWith(target) => facts.docked_with.as_deref() == Some(target),
        Condition::Near { target, within_m } => {
            facts.distances_m.get(target).is_some_and(|distance| {
                distance.is_finite() && *distance >= 0.0 && *distance <= *within_m
            })
        }
        Condition::ScanStage {
            target,
            comparison,
            value,
        } => comparison.compare_i64(
            i64::from(facts.scan_stages.get(target).copied().unwrap_or(0)),
            i64::from(*value),
        ),
    }
}

fn apply_effect_list(
    state: &mut QuestRuntime,
    definitions: &BTreeMap<String, QuestDef>,
    effects: &[Effect],
    facts: &WorldFacts,
    batch: &mut EffectBatch,
) -> Result<(), EffectError> {
    for effect in effects {
        apply_effect(state, definitions, effect, facts, batch)?;
    }
    Ok(())
}

fn apply_effect(
    state: &mut QuestRuntime,
    definitions: &BTreeMap<String, QuestDef>,
    effect: &Effect,
    facts: &WorldFacts,
    batch: &mut EffectBatch,
) -> Result<(), EffectError> {
    match &effect.kind {
        EffectKind::SetFlag { name, value } => {
            state.flags.insert(name.clone(), *value);
        }
        EffectKind::SetVar { name, value } => {
            state.variables.insert(name.clone(), *value);
        }
        EffectKind::AddVar { name, delta } => {
            let old = state.variables.get(name).copied().unwrap_or(0);
            let new = old
                .checked_add(*delta)
                .ok_or_else(|| EffectError::Overflow(name.clone()))?;
            state.variables.insert(name.clone(), new);
        }
        EffectKind::Reputation { faction, delta } => {
            let old = i64::from(state.reputation.get(faction).copied().unwrap_or(0));
            let new = (old + i64::from(*delta)).clamp(-100, 100) as i32;
            state.reputation.insert(faction.clone(), new);
        }
        EffectKind::NpcAffinity { npc, delta } => {
            let old = state.npc_affinity.get(npc).copied().unwrap_or(0);
            let new = old.saturating_add(*delta);
            state.npc_affinity.insert(npc.clone(), new);
        }
        EffectKind::Quest { quest, action } => {
            apply_quest_action(state, definitions, quest, *action, facts, batch)?;
        }
        EffectKind::QuestStage { quest, advance } => {
            if !advance {
                batch
                    .warnings
                    .push(format!("quest_stage effect for '{quest}' does not advance"));
                return Ok(());
            }
            let def = definitions
                .get(quest)
                .cloned()
                .ok_or_else(|| EffectError::UnknownQuest(quest.clone()))?;
            let instance = state
                .quests
                .get(quest)
                .ok_or_else(|| EffectError::UnknownQuest(quest.clone()))?;
            if instance.state != QuestState::Active {
                batch.warnings.push(format!(
                    "quest '{quest}' cannot advance from {:?}",
                    instance.state
                ));
                return Ok(());
            }
            let stage_index = instance
                .stage_index
                .ok_or_else(|| EffectError::NoStages(quest.clone()))?;
            let stage = def
                .stages
                .get(stage_index)
                .ok_or_else(|| EffectError::StageOutOfBounds(quest.clone()))?;
            if !stage_complete(state, quest, stage) {
                batch.warnings.push(format!(
                    "quest '{quest}' stage {stage_index} objectives are not complete"
                ));
                return Ok(());
            }
            advance_completed_stages(state, definitions, &def, facts, batch)?;
        }
        EffectKind::GiveItem { item, count } | EffectKind::GrantItem { item, count } => {
            if *count == 0 {
                return Err(EffectError::InvalidCount(item.clone()));
            }
            let old = state.inventory.get(item).copied().unwrap_or(0);
            let new = old
                .checked_add(*count)
                .ok_or_else(|| EffectError::Overflow(item.clone()))?;
            state.inventory.insert(item.clone(), new);
        }
        EffectKind::GrantCredits { amount } => {
            state.credits = state
                .credits
                .checked_add(*amount)
                .ok_or_else(|| EffectError::Overflow("credits".to_string()))?;
        }
        EffectKind::PlayAnimation { speaker, clip } => {
            batch.animations.push(AnimationRequest {
                speaker: speaker.clone(),
                clip: clip.clone(),
            });
        }
        EffectKind::SpawnMessage { message } => {
            batch.messages.push(message.clone());
        }
    }
    Ok(())
}

fn stage_complete(state: &QuestRuntime, quest: &str, stage: &QuestStage) -> bool {
    let Some(instance) = state.quests.get(quest) else {
        return false;
    };
    stage.objectives.iter().all(|objective| {
        instance
            .objective_progress
            .get(&objective.id)
            .copied()
            .unwrap_or(0)
            >= objective.required_count()
    })
}

fn active_instance(state: &mut QuestRuntime, def: &QuestDef) -> Result<(), EffectError> {
    if def.stages.is_empty() {
        return Err(EffectError::NoStages(def.id.clone()));
    }
    let progress = def
        .stages
        .iter()
        .flat_map(|stage| stage.objectives.iter())
        .map(|objective| (objective.id.clone(), 0))
        .collect();
    state.quests.insert(
        def.id.clone(),
        QuestInstance {
            state: QuestState::Active,
            stage_index: Some(0),
            objective_progress: progress,
        },
    );
    Ok(())
}

fn complete_quest(
    state: &mut QuestRuntime,
    definitions: &BTreeMap<String, QuestDef>,
    def: &QuestDef,
    facts: &WorldFacts,
    batch: &mut EffectBatch,
) -> Result<(), EffectError> {
    if let Some(instance) = state.quests.get_mut(&def.id) {
        instance.state = QuestState::Complete;
    }
    apply_effect_list(state, definitions, &def.rewards, facts, batch)?;
    apply_effect_list(state, definitions, &def.on_complete, facts, batch)
}

fn fail_quest(
    state: &mut QuestRuntime,
    definitions: &BTreeMap<String, QuestDef>,
    def: &QuestDef,
    facts: &WorldFacts,
    batch: &mut EffectBatch,
) -> Result<(), EffectError> {
    if let Some(instance) = state.quests.get_mut(&def.id) {
        instance.state = QuestState::Failed;
    }
    apply_effect_list(state, definitions, &def.on_fail, facts, batch)
}

fn advance_completed_stages(
    state: &mut QuestRuntime,
    definitions: &BTreeMap<String, QuestDef>,
    def: &QuestDef,
    facts: &WorldFacts,
    batch: &mut EffectBatch,
) -> Result<(), EffectError> {
    loop {
        let Some(instance) = state.quests.get(&def.id) else {
            return Ok(());
        };
        if instance.state != QuestState::Active {
            return Ok(());
        }
        let stage_index = instance
            .stage_index
            .ok_or_else(|| EffectError::NoStages(def.id.clone()))?;
        let stage = def
            .stages
            .get(stage_index)
            .ok_or_else(|| EffectError::StageOutOfBounds(def.id.clone()))?;
        if !stage_complete(state, &def.id, stage) {
            return Ok(());
        }
        if stage_index + 1 < def.stages.len() {
            if let Some(instance) = state.quests.get_mut(&def.id) {
                instance.stage_index = Some(stage_index + 1);
            }
        } else {
            complete_quest(state, definitions, def, facts, batch)?;
            return Ok(());
        }
    }
}

fn apply_quest_action(
    state: &mut QuestRuntime,
    definitions: &BTreeMap<String, QuestDef>,
    quest: &str,
    action: QuestAction,
    facts: &WorldFacts,
    batch: &mut EffectBatch,
) -> Result<(), EffectError> {
    let def = definitions
        .get(quest)
        .cloned()
        .ok_or_else(|| EffectError::UnknownQuest(quest.to_string()))?;
    let current = state.quest_state(quest);
    let prerequisites_met = def
        .prerequisites
        .iter()
        .all(|condition| evaluate_condition_in_state(state, condition, facts));

    match action {
        QuestAction::Offer if current == QuestState::Unavailable && prerequisites_met => {
            state
                .quests
                .insert(quest.to_string(), QuestInstance::unavailable());
            if let Some(instance) = state.quests.get_mut(quest) {
                instance.state = QuestState::Offered;
            }
        }
        QuestAction::Accept if current == QuestState::Offered => {
            active_instance(state, &def)?;
        }
        QuestAction::Start
            if (current == QuestState::Unavailable && prerequisites_met)
                || current == QuestState::Offered =>
        {
            active_instance(state, &def)?;
        }
        QuestAction::Decline if current == QuestState::Offered => {
            // Declining deliberately leaves the quest offered.
        }
        QuestAction::Complete if current == QuestState::Active => {
            complete_quest(state, definitions, &def, facts, batch)?;
        }
        QuestAction::Fail if current == QuestState::Active => {
            fail_quest(state, definitions, &def, facts, batch)?;
        }
        QuestAction::Reset
            if matches!(current, QuestState::Complete | QuestState::Failed) && def.repeatable =>
        {
            state
                .quests
                .insert(quest.to_string(), QuestInstance::unavailable());
        }
        _ => {
            batch.warnings.push(format!(
                "quest '{quest}' cannot perform {action:?} from {current:?}"
            ));
        }
    }
    Ok(())
}

fn apply_event_to_quest(
    state: &mut QuestRuntime,
    def: &QuestDef,
    event: &QuestEvent,
) -> Result<(), EffectError> {
    let Some(instance) = state.quests.get(&def.id) else {
        return Ok(());
    };
    if instance.state != QuestState::Active {
        return Ok(());
    }
    let stage_index = instance
        .stage_index
        .ok_or_else(|| EffectError::NoStages(def.id.clone()))?;
    let stage = def
        .stages
        .get(stage_index)
        .cloned()
        .ok_or_else(|| EffectError::StageOutOfBounds(def.id.clone()))?;

    for objective in stage.objectives {
        match (&objective.kind, event) {
            (ObjectiveKind::Flag { flag }, QuestEvent::Flag(event_flag)) if flag == event_flag => {
                if let Some(instance) = state.quests.get_mut(&def.id) {
                    instance.objective_progress.insert(objective.id, 1);
                }
            }
            (ObjectiveKind::Dock { target }, QuestEvent::Dock(event_target))
                if target == event_target =>
            {
                if let Some(instance) = state.quests.get_mut(&def.id) {
                    instance.objective_progress.insert(objective.id, 1);
                }
            }
            (
                ObjectiveKind::Mine { resource, count },
                QuestEvent::Mine {
                    resource: event_resource,
                    amount,
                },
            ) if resource == event_resource => {
                if let Some(instance) = state.quests.get_mut(&def.id) {
                    let progress = instance
                        .objective_progress
                        .get(&objective.id)
                        .copied()
                        .unwrap_or(0);
                    let new = progress.saturating_add(*amount).min(*count);
                    instance.objective_progress.insert(objective.id, new);
                }
            }
            (
                ObjectiveKind::Deliver {
                    item,
                    count,
                    consume,
                },
                QuestEvent::Deliver {
                    item: event_item,
                    count: event_count,
                },
            ) if item == event_item => {
                let progress = state
                    .quests
                    .get(&def.id)
                    .and_then(|instance| instance.objective_progress.get(&objective.id))
                    .copied()
                    .unwrap_or(0);
                let remaining = count.saturating_sub(progress);
                let amount = (*event_count).min(remaining);
                if amount == 0 {
                    continue;
                }
                let available = state.inventory.get(item).copied().unwrap_or(0);
                if available < amount {
                    continue;
                }
                if let Some(instance) = state.quests.get_mut(&def.id) {
                    instance
                        .objective_progress
                        .insert(objective.id, progress + amount);
                }
                if *consume {
                    state.inventory.insert(item.clone(), available - amount);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Owns immutable quest definitions and the single mutable runtime state.
pub struct QuestManager {
    definitions: BTreeMap<String, QuestDef>,
    runtime: QuestRuntime,
}

impl Default for QuestManager {
    fn default() -> Self {
        Self {
            definitions: BTreeMap::new(),
            runtime: QuestRuntime::default(),
        }
    }
}

impl QuestManager {
    pub fn new(definitions: impl IntoIterator<Item = QuestDef>) -> Result<Self, ValidationError> {
        let mut manager = Self::default();
        for def in definitions {
            manager.add_quest(def)?;
        }
        Ok(manager)
    }

    pub fn add_quest(&mut self, def: QuestDef) -> Result<(), ValidationError> {
        if self.definitions.contains_key(&def.id) {
            return Err(ValidationError::new(
                format!("quests.{}", def.id),
                "duplicate quest id",
            ));
        }
        let report = validate_quest(&def);
        if let Some(error) = report.errors.into_iter().next() {
            return Err(error);
        }
        self.definitions.insert(def.id.clone(), def);
        Ok(())
    }

    pub fn definitions(&self) -> &BTreeMap<String, QuestDef> {
        &self.definitions
    }

    pub fn runtime(&self) -> &QuestRuntime {
        &self.runtime
    }

    pub fn instance(&self, quest: &str) -> Option<&QuestInstance> {
        self.runtime.quests.get(quest)
    }

    pub fn evaluate(&self, condition: &Condition) -> bool {
        self.evaluate_condition(condition, &WorldFacts::default())
    }

    pub fn evaluate_condition(&self, condition: &Condition, facts: &WorldFacts) -> bool {
        evaluate_condition_in_state(&self.runtime, condition, facts)
    }

    /// Validate cross-quest references after all definitions have been added.
    pub fn validate(&self) -> ValidationReport {
        let mut report = ValidationReport::default();
        for def in self.definitions.values() {
            report.extend(validate_quest(def));
        }
        for def in self.definitions.values() {
            let mut references = BTreeSet::new();
            for condition in &def.prerequisites {
                collect_condition_quests(condition, &mut references);
            }
            for effect in def
                .rewards
                .iter()
                .chain(&def.on_complete)
                .chain(&def.on_fail)
            {
                collect_effect_quests(effect, &mut references);
            }
            for quest in references {
                if !self.definitions.contains_key(&quest) {
                    report.error(
                        format!("quests.{}.references", def.id),
                        format!("unknown quest '{quest}'"),
                    );
                }
            }
        }
        report
    }

    /// Apply a list atomically. If any effect fails, no runtime state changes.
    pub fn apply_effects(&mut self, effects: &[Effect]) -> Result<EffectBatch, EffectError> {
        self.apply_effects_with_facts(effects, &WorldFacts::default())
    }

    pub fn apply_effects_with_facts(
        &mut self,
        effects: &[Effect],
        facts: &WorldFacts,
    ) -> Result<EffectBatch, EffectError> {
        let mut next = self.runtime.clone();
        let mut batch = EffectBatch::default();
        apply_effect_list(&mut next, &self.definitions, effects, facts, &mut batch)?;
        self.runtime = next;
        Ok(batch)
    }

    /// Apply an objective event and any resulting stage/reward transitions
    /// atomically. Counters are capped at their authored required count.
    pub fn record_event(&mut self, event: QuestEvent) -> Result<EffectBatch, EffectError> {
        self.record_event_with_facts(event, &WorldFacts::default())
    }

    pub fn record_event_with_facts(
        &mut self,
        event: QuestEvent,
        facts: &WorldFacts,
    ) -> Result<EffectBatch, EffectError> {
        let mut next = self.runtime.clone();
        let mut batch = EffectBatch::default();
        let quest_ids: Vec<String> = next
            .quests
            .iter()
            .filter(|(_, instance)| instance.state == QuestState::Active)
            .map(|(id, _)| id.clone())
            .collect();
        for quest_id in quest_ids {
            let def = self
                .definitions
                .get(&quest_id)
                .cloned()
                .ok_or_else(|| EffectError::UnknownQuest(quest_id.clone()))?;
            apply_event_to_quest(&mut next, &def, &event)?;
            advance_completed_stages(&mut next, &self.definitions, &def, facts, &mut batch)?;
        }
        self.runtime = next;
        Ok(batch)
    }
}

fn collect_condition_quests(condition: &Condition, output: &mut BTreeSet<String>) {
    match condition {
        Condition::All(conditions) | Condition::Any(conditions) => {
            for condition in conditions {
                collect_condition_quests(condition, output);
            }
        }
        Condition::Not(condition) => collect_condition_quests(condition, output),
        Condition::Quest { quest, .. }
        | Condition::QuestStage { quest, .. }
        | Condition::HasQuest(quest) => {
            output.insert(quest.clone());
        }
        _ => {}
    }
}

fn collect_effect_quests(effect: &Effect, output: &mut BTreeSet<String>) {
    match &effect.kind {
        EffectKind::Quest { quest, .. } | EffectKind::QuestStage { quest, .. } => {
            output.insert(quest.clone());
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(id: &str, kind: EffectKind) -> Effect {
        Effect::with_id(id, kind)
    }

    fn quest_action(quest: &str, action: QuestAction) -> Effect {
        Effect::new(EffectKind::Quest {
            quest: quest.to_string(),
            action,
        })
    }

    fn haul_quest() -> QuestDef {
        let mut def = QuestDef::new(
            "haul_ore_vexa",
            "Haul Ore to Vexa Port",
            vec![
                QuestStage::new(
                    "load",
                    vec![Objective::new(
                        "mine_iron",
                        ObjectiveKind::Mine {
                            resource: "iron_ore".to_string(),
                            count: 10,
                        },
                    )],
                ),
                QuestStage::new(
                    "deliver",
                    vec![
                        Objective::new(
                            "dock_vexa",
                            ObjectiveKind::Dock {
                                target: "station:vexa_port".to_string(),
                            },
                        ),
                        Objective::new(
                            "hand_over",
                            ObjectiveKind::Deliver {
                                item: "iron_ore".to_string(),
                                count: 10,
                                consume: true,
                            },
                        ),
                    ],
                ),
            ],
        );
        def.prerequisites.push(Condition::Flag {
            name: "survey.intro_seen".to_string(),
            value: true,
        });
        def.rewards = vec![
            Effect::new(EffectKind::GrantCredits { amount: 1200 }),
            Effect::new(EffectKind::Reputation {
                faction: "veyra_authority".to_string(),
                delta: 8,
            }),
        ];
        def.on_complete.push(Effect::new(EffectKind::SetFlag {
            name: "haul.completed".to_string(),
            value: true,
        }));
        def
    }

    fn sample_dialogue() -> DialogueTree {
        let mut nodes = BTreeMap::new();
        nodes.insert(
            "greet".to_string(),
            DialogueNode::new(NodeKind::Line(LineNode::new(
                "npc.mara",
                "dialogue.mara.haul_greeting",
                "route",
            ))),
        );
        nodes.insert("route".to_string(), {
            let mut node = DialogueNode::new(NodeKind::Branch(BranchNode {
                arms: vec![BranchArm::new(
                    Condition::Quest {
                        quest: "haul_ore_vexa".to_string(),
                        state: QuestState::Active,
                    },
                    "already",
                )],
            }));
            node.fallback = Some("menu".to_string());
            node
        });
        nodes.insert(
            "menu".to_string(),
            DialogueNode::new(NodeKind::Choice(ChoiceNode {
                choices: vec![
                    Choice {
                        effects: vec![
                            named(
                                "haul.accept_quest",
                                EffectKind::Quest {
                                    quest: "haul_ore_vexa".to_string(),
                                    action: QuestAction::Accept,
                                },
                            ),
                            named(
                                "haul.accept_flag",
                                EffectKind::SetFlag {
                                    name: "haul.accepted".to_string(),
                                    value: true,
                                },
                            ),
                        ],
                        ..Choice::new("accept", "dialogue.choice.accept", "accepted")
                    },
                    Choice::new("leave", "dialogue.choice.leave", "bye"),
                ],
            })),
        );
        nodes.insert(
            "accepted".to_string(),
            DialogueNode::new(NodeKind::Effect(EffectNode::new(
                "haul.accept_effects",
                vec![Effect::new(EffectKind::SpawnMessage {
                    message: "quest.accepted".to_string(),
                })],
                "end_accepted",
            ))),
        );
        nodes.insert(
            "already".to_string(),
            DialogueNode::new(NodeKind::Line(LineNode::new(
                "npc.mara",
                "dialogue.mara.already",
                "end_in_progress",
            ))),
        );
        nodes.insert(
            "bye".to_string(),
            DialogueNode::new(NodeKind::Line(LineNode::new(
                "npc.mara",
                "dialogue.mara.bye",
                "end_bye",
            ))),
        );
        for (id, end_id) in [
            ("end_accepted", "accepted"),
            ("end_in_progress", "in_progress"),
            ("end_bye", "bye"),
        ] {
            nodes.insert(
                id.to_string(),
                DialogueNode::new(NodeKind::End(EndNode::new(end_id))),
            );
        }
        DialogueTree::new("veyra_dock.haul_offer", "greet", nodes)
    }

    #[test]
    fn sample_hauling_quest_runs_through_both_stages() {
        let mut manager = QuestManager::new(vec![haul_quest()]).unwrap();
        manager
            .apply_effects(&[
                Effect::new(EffectKind::SetFlag {
                    name: "survey.intro_seen".to_string(),
                    value: true,
                }),
                quest_action("haul_ore_vexa", QuestAction::Offer),
                quest_action("haul_ore_vexa", QuestAction::Accept),
                Effect::new(EffectKind::GrantItem {
                    item: "iron_ore".to_string(),
                    count: 10,
                }),
            ])
            .unwrap();
        assert_eq!(
            manager.runtime().quest_state("haul_ore_vexa"),
            QuestState::Active
        );
        assert_eq!(manager.runtime().quest_stage("haul_ore_vexa"), 0);

        manager
            .record_event(QuestEvent::Mine {
                resource: "iron_ore".to_string(),
                amount: 4,
            })
            .unwrap();
        assert_eq!(manager.runtime().quest_stage("haul_ore_vexa"), 0);
        assert_eq!(
            manager
                .instance("haul_ore_vexa")
                .unwrap()
                .objective_progress["mine_iron"],
            4
        );

        manager
            .record_event(QuestEvent::Mine {
                resource: "iron_ore".to_string(),
                amount: 6,
            })
            .unwrap();
        assert_eq!(manager.runtime().quest_stage("haul_ore_vexa"), 1);

        manager
            .record_event(QuestEvent::Dock("station:vexa_port".to_string()))
            .unwrap();
        assert_eq!(
            manager.runtime().quest_state("haul_ore_vexa"),
            QuestState::Active
        );
        manager
            .record_event(QuestEvent::Deliver {
                item: "iron_ore".to_string(),
                count: 10,
            })
            .unwrap();

        assert_eq!(
            manager.runtime().quest_state("haul_ore_vexa"),
            QuestState::Complete
        );
        assert_eq!(manager.runtime().credits, 1200);
        assert_eq!(manager.runtime().reputation["veyra_authority"], 8);
        assert_eq!(manager.runtime().inventory["iron_ore"], 0);
        assert!(manager.runtime().flags["haul.completed"]);
    }

    #[test]
    fn effects_are_atomic_on_failure() {
        let mut manager = QuestManager::new(vec![haul_quest()]).unwrap();
        let before = manager.runtime().clone();
        let error = manager
            .apply_effects(&[
                Effect::new(EffectKind::SetVar {
                    name: "haul.conversations".to_string(),
                    value: 1,
                }),
                quest_action("missing_quest", QuestAction::Accept),
            ])
            .unwrap_err();
        assert!(matches!(error, EffectError::UnknownQuest(_)));
        assert_eq!(manager.runtime(), &before);
    }

    #[test]
    fn illegal_transition_is_a_no_op_with_warning() {
        let mut manager = QuestManager::new(vec![haul_quest()]).unwrap();
        let batch = manager
            .apply_effects(&[quest_action("haul_ore_vexa", QuestAction::Accept)])
            .unwrap();
        assert_eq!(
            manager.runtime().quest_state("haul_ore_vexa"),
            QuestState::Unavailable
        );
        assert_eq!(batch.warnings.len(), 1);
    }

    #[test]
    fn stage_advance_waits_for_objectives() {
        let mut manager = QuestManager::new(vec![haul_quest()]).unwrap();
        manager
            .apply_effects(&[
                Effect::new(EffectKind::SetFlag {
                    name: "survey.intro_seen".to_string(),
                    value: true,
                }),
                quest_action("haul_ore_vexa", QuestAction::Start),
            ])
            .unwrap();
        let batch = manager
            .apply_effects(&[Effect::new(EffectKind::QuestStage {
                quest: "haul_ore_vexa".to_string(),
                advance: true,
            })])
            .unwrap();
        assert_eq!(manager.runtime().quest_stage("haul_ore_vexa"), 0);
        assert!(!batch.warnings.is_empty());
    }

    #[test]
    fn conditions_use_quest_variables_inventory_and_world_facts() {
        let mut manager = QuestManager::new(vec![haul_quest()]).unwrap();
        manager
            .apply_effects(&[
                Effect::new(EffectKind::SetVar {
                    name: "haul.conversations".to_string(),
                    value: 2,
                }),
                Effect::new(EffectKind::Reputation {
                    faction: "veyra_authority".to_string(),
                    delta: 1000,
                }),
                Effect::new(EffectKind::GrantItem {
                    item: "iron_ore".to_string(),
                    count: 3,
                }),
            ])
            .unwrap();
        assert!(manager.evaluate(&Condition::Var {
            name: "haul.conversations".to_string(),
            comparison: Comparison::Gte,
            value: 2,
        }));
        assert_eq!(manager.runtime().reputation["veyra_authority"], 100);
        assert!(manager.evaluate(&Condition::HasItem {
            item: "iron_ore".to_string(),
            count: 3,
        }));
        let mut facts = WorldFacts::default();
        facts.docked_with = Some("station:vexa_port".to_string());
        facts
            .distances_m
            .insert("station:vexa_port".to_string(), 50.0);
        assert!(manager.evaluate_condition(&Condition::DockedAny, &facts));
        assert!(manager.evaluate_condition(
            &Condition::Near {
                target: "station:vexa_port".to_string(),
                within_m: 50.0,
            },
            &facts,
        ));
    }

    #[test]
    fn sample_dialogue_passes_validation() {
        let report = validate_dialogue(&sample_dialogue());
        assert!(report.is_valid(), "{report:?}");
    }

    #[test]
    fn validation_rejects_dead_end() {
        let mut nodes = BTreeMap::new();
        nodes.insert(
            "start".to_string(),
            DialogueNode::new(NodeKind::Line(LineNode::new(
                "narrator",
                "dialogue.dead_end",
                "",
            ))),
        );
        let report = validate_dialogue(&DialogueTree::new("bad", "start", nodes));
        assert!(!report.is_valid());
        assert!(report.errors.iter().any(|error| {
            error.message.contains("line requires next")
                || error.message.contains("no outgoing edge")
        }));
    }

    #[test]
    fn validation_rejects_duplicate_effect_ids() {
        let mut tree = sample_dialogue();
        let accepted = tree.nodes.get_mut("accepted").unwrap();
        let NodeKind::Effect(effect_node) = &mut accepted.kind else {
            panic!("expected effect node");
        };
        effect_node.effects.push(named(
            "haul.accept_quest",
            EffectKind::SetVar {
                name: "duplicate".to_string(),
                value: 1,
            },
        ));
        let report = validate_dialogue(&tree);
        assert!(!report.is_valid());
        assert!(report.errors.iter().any(|error| {
            error
                .message
                .contains("duplicate effect id 'haul.accept_quest'")
        }));
    }

    #[test]
    fn validation_rejects_dead_cycle() {
        let mut nodes = BTreeMap::new();
        for (id, next) in [("a", "b"), ("b", "a")] {
            nodes.insert(
                id.to_string(),
                DialogueNode::new(NodeKind::Effect(EffectNode::new(
                    format!("effect_{id}"),
                    vec![Effect::new(EffectKind::SetFlag {
                        name: format!("flag.{id}"),
                        value: true,
                    })],
                    next,
                ))),
            );
        }
        let report = validate_dialogue(&DialogueTree::new("cycle", "a", nodes));
        assert!(!report.is_valid());
        assert!(
            report
                .errors
                .iter()
                .any(|error| { error.message.contains("dead end or dead cycle") })
        );
    }
}
