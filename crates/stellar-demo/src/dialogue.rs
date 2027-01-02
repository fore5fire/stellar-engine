//! Pure dialogue graph runtime.
//!
//! Dialogue definitions live in [`crate::quests`]. This module owns only
//! transient session state and immutable tree registrations. It has no Bevy,
//! I/O, clock, or serialization dependency; adapters supply [`WorldFacts`]
//! and forward the returned events/effect output to their presentation and
//! message layers.
//!
//! A runtime action returns a [`DialogueUpdate`]. Silent branch/effect nodes
//! are traversed immediately, while lines and choices remain current until
//! the adapter supplies input. Effects are always submitted to
//! [`QuestManager`], never written to quest state directly.

use crate::quests::{
    Choice, ChoiceStyle, DialogueNode, DialogueTree, Effect, EffectBatch, EffectError, NodeKind,
    QuestManager, ValidationError, WorldFacts, validate_dialogue,
};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

/// Immutable dialogue trees, keyed by their stable content id.
///
/// Trees are reference counted so an open session keeps its original tree
/// alive if a development content reload replaces a registry entry.
#[derive(Clone, Debug, Default)]
pub struct DialogueRegistry {
    trees: BTreeMap<String, Arc<DialogueTree>>,
}

impl DialogueRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_trees(
        trees: impl IntoIterator<Item = DialogueTree>,
    ) -> Result<Self, ValidationError> {
        let mut registry = Self::new();
        for tree in trees {
            registry.add_tree(tree)?;
        }
        Ok(registry)
    }

    /// Validate and register one tree. Warnings do not prevent registration.
    pub fn add_tree(&mut self, tree: DialogueTree) -> Result<(), ValidationError> {
        if self.trees.contains_key(&tree.id) {
            return Err(ValidationError {
                path: format!("dialogue.{}", tree.id),
                message: "duplicate dialogue tree id".to_string(),
            });
        }
        let report = validate_dialogue(&tree);
        if let Some(error) = report.errors.into_iter().next() {
            return Err(error);
        }
        self.trees.insert(tree.id.clone(), Arc::new(tree));
        Ok(())
    }

    pub fn get(&self, tree_id: &str) -> Option<&Arc<DialogueTree>> {
        self.trees.get(tree_id)
    }

    pub fn trees(&self) -> &BTreeMap<String, Arc<DialogueTree>> {
        &self.trees
    }

    pub fn len(&self) -> usize {
        self.trees.len()
    }

    pub fn is_empty(&self) -> bool {
        self.trees.is_empty()
    }
}

/// Transient state for one hail. A finished session is retained so adapters
/// can inspect its final node/history; it is no longer active for input.
#[derive(Clone, Debug)]
pub struct DialogueSession {
    pub session_id: u64,
    pub tree_id: String,
    pub current_node: String,
    /// Every node entered during this session, including silent and skipped
    /// nodes. The current node is the last entry.
    pub history: Vec<String>,
    /// Stable hailable id supplied by the game-side spawn binding.
    pub speaker_target: Option<String>,
    pub active: bool,
    pub end_id: Option<String>,
    pub interrupted: bool,
    tree: Arc<DialogueTree>,
}

impl DialogueSession {
    pub fn tree(&self) -> &DialogueTree {
        &self.tree
    }

    pub fn node(&self) -> Option<&DialogueNode> {
        self.tree.nodes.get(&self.current_node)
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Resolve a content speaker key without requiring NPC definitions.
    /// Explicit NPC/player/narrator ids stay unchanged; `self` and hailable
    /// speaker keys resolve to the target bound at hail time.
    pub fn resolve_speaker(&self, speaker: &str) -> Result<String, DialogueError> {
        resolve_speaker(self.speaker_target.as_deref(), speaker)
    }
}

/// A hailable's dialogue entry points and optional hail gates.
///
/// Range is checked in f64 physics-space metres through [`WorldFacts`]. A
/// docked hail uses `docked_tree`/`docked_entry` when present, otherwise the
/// default entry. Docked hails do not need a distance sample.
#[derive(Clone, Debug, PartialEq)]
pub struct HailableBinding {
    pub hailable_id: String,
    pub default_tree: String,
    pub docked_tree: Option<String>,
    pub default_entry: Option<String>,
    pub docked_entry: Option<String>,
    pub range_m: Option<f64>,
    pub requires_docked: bool,
}

impl HailableBinding {
    pub fn new(hailable_id: impl Into<String>, default_tree: impl Into<String>) -> Self {
        Self {
            hailable_id: hailable_id.into(),
            default_tree: default_tree.into(),
            docked_tree: None,
            default_entry: None,
            docked_entry: None,
            range_m: None,
            requires_docked: false,
        }
    }

    pub fn with_docked_tree(mut self, tree_id: impl Into<String>) -> Self {
        self.docked_tree = Some(tree_id.into());
        self
    }

    pub fn with_default_entry(mut self, entry: impl Into<String>) -> Self {
        self.default_entry = Some(entry.into());
        self
    }

    pub fn with_docked_entry(mut self, entry: impl Into<String>) -> Self {
        self.docked_entry = Some(entry.into());
        self
    }

    pub fn with_range(mut self, range_m: f64) -> Self {
        self.range_m = Some(range_m);
        self
    }

    pub fn with_requires_docked(mut self, requires_docked: bool) -> Self {
        self.requires_docked = requires_docked;
        self
    }
}

/// Abstract player input. Choice indices refer to the visible choices
/// returned by [`DialogueRuntime::choices`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogueIntent {
    Advance,
    SelectChoice(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogueOpened {
    pub session_id: u64,
    pub tree_id: String,
    pub speaker_target: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogueLine {
    pub session_id: u64,
    pub node_id: String,
    /// Resolved speaker id. The authored key is retained separately.
    pub speaker: String,
    pub speaker_key: String,
    pub text_key: String,
    pub audio_id: Option<String>,
    pub viseme_track_id: Option<String>,
    pub animation_clip: Option<String>,
    pub portrait: Option<String>,
    pub auto_advance_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogueEnded {
    pub session_id: u64,
    pub tree_id: String,
    /// `None` for cancellation or a guard failure which has no authored end.
    pub end_id: Option<String>,
    pub interrupted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DialogueEvent {
    Opened(DialogueOpened),
    Line(DialogueLine),
    Ended(DialogueEnded),
}

/// A visible choice and its current selectability.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogueChoice {
    pub id: String,
    pub text: String,
    pub style: ChoiceStyle,
    pub selectable: bool,
    pub disabled_reason: Option<String>,
}

/// Events and non-scalar effect output produced by one runtime action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogueUpdate {
    pub session_id: u64,
    pub events: Vec<DialogueEvent>,
    pub effects: EffectBatch,
}

impl DialogueUpdate {
    fn new(session_id: u64) -> Self {
        Self {
            session_id,
            events: Vec::new(),
            effects: EffectBatch::default(),
        }
    }

    fn absorb(&mut self, mut batch: EffectBatch) {
        self.effects.animations.append(&mut batch.animations);
        self.effects.messages.append(&mut batch.messages);
        self.effects.warnings.append(&mut batch.warnings);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum DialogueError {
    UnknownTree(String),
    UnknownNode {
        tree_id: String,
        node_id: String,
    },
    SessionActive,
    SessionNotActive,
    SessionIdExhausted,
    NotLine {
        node_id: String,
    },
    NotChoice {
        node_id: String,
    },
    ChoiceNotFound(String),
    ChoiceIndexOutOfBounds(usize),
    ChoiceDisabled(String),
    MissingSpeakerTarget(String),
    Effect(EffectError),
    HailOutOfRange {
        hailable_id: String,
        distance_m: Option<f64>,
        range_m: f64,
    },
    HailRequiresDocked(String),
    InvalidHailableRange(String),
    /// A cycle of silent nodes must not be able to hang a frame. Cycles with
    /// a line/choice/end exit are legal and do not hit this limit.
    TraversalLimit {
        tree_id: String,
    },
}

impl fmt::Display for DialogueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownTree(id) => write!(f, "unknown dialogue tree '{id}'"),
            Self::UnknownNode { tree_id, node_id } => {
                write!(f, "dialogue '{tree_id}' has no node '{node_id}'")
            }
            Self::SessionActive => write!(f, "another dialogue session is active"),
            Self::SessionNotActive => write!(f, "no active dialogue session"),
            Self::SessionIdExhausted => write!(f, "dialogue session id space exhausted"),
            Self::NotLine { node_id } => write!(f, "dialogue node '{node_id}' is not a line"),
            Self::NotChoice { node_id } => {
                write!(f, "dialogue node '{node_id}' is not a choice")
            }
            Self::ChoiceNotFound(id) => write!(f, "dialogue choice '{id}' is not visible"),
            Self::ChoiceIndexOutOfBounds(index) => {
                write!(f, "dialogue choice index {index} is out of bounds")
            }
            Self::ChoiceDisabled(id) => write!(f, "dialogue choice '{id}' is disabled"),
            Self::MissingSpeakerTarget(speaker) => {
                write!(f, "speaker '{speaker}' requires a hail target")
            }
            Self::Effect(error) => write!(f, "dialogue effect failed: {error}"),
            Self::HailOutOfRange {
                hailable_id,
                distance_m,
                range_m,
            } => write!(
                f,
                "hailable '{hailable_id}' is out of range (distance {distance_m:?}, range {range_m})"
            ),
            Self::HailRequiresDocked(id) => {
                write!(
                    f,
                    "hailable '{id}' requires the player to be docked with it"
                )
            }
            Self::InvalidHailableRange(id) => {
                write!(f, "hailable '{id}' has an invalid range")
            }
            Self::TraversalLimit { tree_id } => {
                write!(
                    f,
                    "dialogue tree '{tree_id}' exceeded the silent traversal limit"
                )
            }
        }
    }
}

impl std::error::Error for DialogueError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Effect(error) => Some(error),
            _ => None,
        }
    }
}

impl From<EffectError> for DialogueError {
    fn from(error: EffectError) -> Self {
        Self::Effect(error)
    }
}

/// Owns the tree registry and at most one active dialogue session.
#[derive(Debug)]
pub struct DialogueRuntime {
    registry: DialogueRegistry,
    session: Option<DialogueSession>,
    next_session_id: u64,
}

impl Default for DialogueRuntime {
    fn default() -> Self {
        Self::new(DialogueRegistry::new())
    }
}

impl DialogueRuntime {
    pub fn new(registry: DialogueRegistry) -> Self {
        Self {
            registry,
            session: None,
            next_session_id: 1,
        }
    }

    pub fn from_trees(
        trees: impl IntoIterator<Item = DialogueTree>,
    ) -> Result<Self, ValidationError> {
        Ok(Self::new(DialogueRegistry::from_trees(trees)?))
    }

    pub fn registry(&self) -> &DialogueRegistry {
        &self.registry
    }

    pub fn add_tree(&mut self, tree: DialogueTree) -> Result<(), ValidationError> {
        self.registry.add_tree(tree)
    }

    /// Returns the current session, including a just-finished session.
    pub fn session(&self) -> Option<&DialogueSession> {
        self.session.as_ref()
    }

    pub fn active_session(&self) -> Option<&DialogueSession> {
        self.session.as_ref().filter(|session| session.active)
    }

    /// Open a tree directly. This is the entry point for quest-offer dialogue
    /// and other non-hailable callers; `entry` overrides the tree entry.
    pub fn open_tree(
        &mut self,
        tree_id: &str,
        entry: Option<&str>,
        speaker_target: Option<String>,
        quests: &mut QuestManager,
        facts: &WorldFacts,
    ) -> Result<DialogueUpdate, DialogueError> {
        self.ensure_can_open()?;
        let tree = self
            .registry
            .get(tree_id)
            .cloned()
            .ok_or_else(|| DialogueError::UnknownTree(tree_id.to_string()))?;
        let entry = entry.unwrap_or(&tree.entry).to_string();
        if !tree.nodes.contains_key(&entry) {
            return Err(DialogueError::UnknownNode {
                tree_id: tree_id.to_string(),
                node_id: entry,
            });
        }
        let session_id = self.next_session_id;
        self.next_session_id = self
            .next_session_id
            .checked_add(1)
            .ok_or(DialogueError::SessionIdExhausted)?;
        let session = DialogueSession {
            session_id,
            tree_id: tree.id.clone(),
            current_node: entry,
            history: Vec::new(),
            speaker_target: speaker_target.clone(),
            active: true,
            end_id: None,
            interrupted: false,
            tree,
        };
        self.session = Some(session);
        let mut update = DialogueUpdate::new(session_id);
        update.events.push(DialogueEvent::Opened(DialogueOpened {
            session_id,
            tree_id: tree_id.to_string(),
            speaker_target,
        }));
        self.run(&mut update, quests, facts)?;
        Ok(update)
    }

    /// Convenience direct hail with a required stable target id.
    pub fn hail_tree(
        &mut self,
        tree_id: &str,
        entry: Option<&str>,
        speaker_target: impl Into<String>,
        quests: &mut QuestManager,
        facts: &WorldFacts,
    ) -> Result<DialogueUpdate, DialogueError> {
        self.open_tree(tree_id, entry, Some(speaker_target.into()), quests, facts)
    }

    /// Hail through a game-side binding, selecting default/docked content and
    /// applying range/docking gates before opening the session.
    pub fn hail(
        &mut self,
        binding: &HailableBinding,
        quests: &mut QuestManager,
        facts: &WorldFacts,
    ) -> Result<DialogueUpdate, DialogueError> {
        self.ensure_can_open()?;
        let docked = facts.docked_with.as_deref() == Some(binding.hailable_id.as_str());
        if binding.requires_docked && !docked {
            return Err(DialogueError::HailRequiresDocked(
                binding.hailable_id.clone(),
            ));
        }
        if !docked {
            if let Some(range_m) = binding.range_m {
                if !range_m.is_finite() || range_m < 0.0 {
                    return Err(DialogueError::InvalidHailableRange(
                        binding.hailable_id.clone(),
                    ));
                }
                let distance_m = facts.distances_m.get(&binding.hailable_id).copied();
                if !distance_m.is_some_and(|distance| {
                    distance.is_finite() && distance >= 0.0 && distance <= range_m
                }) {
                    return Err(DialogueError::HailOutOfRange {
                        hailable_id: binding.hailable_id.clone(),
                        distance_m,
                        range_m,
                    });
                }
            }
        }

        let (tree_id, entry) = match (docked, binding.docked_tree.as_deref()) {
            (true, Some(docked_tree)) => (docked_tree, binding.docked_entry.as_deref()),
            _ => (
                binding.default_tree.as_str(),
                binding.default_entry.as_deref(),
            ),
        };
        self.open_tree(
            tree_id,
            entry,
            Some(binding.hailable_id.clone()),
            quests,
            facts,
        )
    }

    pub fn apply_intent(
        &mut self,
        intent: DialogueIntent,
        quests: &mut QuestManager,
        facts: &WorldFacts,
    ) -> Result<DialogueUpdate, DialogueError> {
        match intent {
            DialogueIntent::Advance => self.advance(quests, facts),
            DialogueIntent::SelectChoice(index) => self.select_choice(index, quests, facts),
        }
    }

    /// Leave the current line and enter its `next` node.
    pub fn advance(
        &mut self,
        quests: &mut QuestManager,
        facts: &WorldFacts,
    ) -> Result<DialogueUpdate, DialogueError> {
        let session = self.require_active_session()?;
        let node = node_for_session(&session)?;
        let next = match &node.kind {
            NodeKind::Line(line) => line.next.clone(),
            _ => {
                return Err(DialogueError::NotLine {
                    node_id: session.current_node.clone(),
                });
            }
        };
        let mut update = DialogueUpdate::new(session.session_id);
        self.transition(&session, &node, &[], next, quests, facts, &mut update)?;
        Ok(update)
    }

    /// Return visible choices in authored order. Hidden choices are omitted
    /// when their condition fails. Disabled choices remain visible but are
    /// not selectable. A guarded normal choice is omitted when its condition
    /// fails; authors use `Disabled` when they want to show the lock.
    pub fn choices(
        &self,
        quests: &QuestManager,
        facts: &WorldFacts,
    ) -> Result<Vec<DialogueChoice>, DialogueError> {
        let session = self.require_active_session()?;
        let (_, choices) = current_choice(&session)?;
        Ok(choice_options(&choices, quests, facts)
            .into_iter()
            .map(|(_, choice)| choice)
            .collect())
    }

    /// Select by visible index, re-evaluating conditions at selection time.
    pub fn select_choice(
        &mut self,
        index: usize,
        quests: &mut QuestManager,
        facts: &WorldFacts,
    ) -> Result<DialogueUpdate, DialogueError> {
        let session = self.require_active_session()?;
        let (node, choices) = current_choice(&session)?;
        let options = choice_options(&choices, quests, facts);
        let Some((choice_index, option)) = options.get(index).cloned() else {
            return Err(DialogueError::ChoiceIndexOutOfBounds(index));
        };
        if !option.selectable {
            return Err(DialogueError::ChoiceDisabled(option.id));
        }
        let choice = choices[choice_index].clone();
        self.select_raw_choice(&session, &node, choice, quests, facts)
    }

    /// Select by stable choice id. Hidden or unknown ids are not selectable.
    pub fn select_choice_by_id(
        &mut self,
        choice_id: &str,
        quests: &mut QuestManager,
        facts: &WorldFacts,
    ) -> Result<DialogueUpdate, DialogueError> {
        let session = self.require_active_session()?;
        let (node, choices) = current_choice(&session)?;
        let options = choice_options(&choices, quests, facts);
        let Some((choice_index, option)) = options
            .into_iter()
            .find(|(_, option)| option.id.as_str() == choice_id)
        else {
            return Err(DialogueError::ChoiceNotFound(choice_id.to_string()));
        };
        if !option.selectable {
            return Err(DialogueError::ChoiceDisabled(option.id));
        }
        let choice = choices[choice_index].clone();
        self.select_raw_choice(&session, &node, choice, quests, facts)
    }

    /// Cancel the active session. The current node's `on_exit` runs unless
    /// `no_exit_on_cancel` is set; already-applied effects are not rolled back.
    pub fn cancel(
        &mut self,
        quests: &mut QuestManager,
        facts: &WorldFacts,
    ) -> Result<DialogueUpdate, DialogueError> {
        let session = self.require_active_session()?;
        let node = node_for_session(&session)?;
        let mut update = DialogueUpdate::new(session.session_id);
        if !node.no_exit_on_cancel {
            Self::apply_effects(
                session.speaker_target.as_deref(),
                quests,
                facts,
                &node.on_exit,
                &mut update,
            )?;
        }
        self.finish(&mut update, None, true)?;
        Ok(update)
    }

    fn ensure_can_open(&self) -> Result<(), DialogueError> {
        if self.session.as_ref().is_some_and(|session| session.active) {
            Err(DialogueError::SessionActive)
        } else {
            Ok(())
        }
    }

    fn require_active_session(&self) -> Result<DialogueSession, DialogueError> {
        self.active_session()
            .cloned()
            .ok_or(DialogueError::SessionNotActive)
    }

    fn select_raw_choice(
        &mut self,
        session: &DialogueSession,
        node: &DialogueNode,
        choice: Choice,
        quests: &mut QuestManager,
        facts: &WorldFacts,
    ) -> Result<DialogueUpdate, DialogueError> {
        let mut update = DialogueUpdate::new(session.session_id);
        self.transition(
            session,
            node,
            &choice.effects,
            choice.to.clone(),
            quests,
            facts,
            &mut update,
        )?;
        Ok(update)
    }

    /// Apply current-node exit effects, then choice effects, then enter the
    /// selected target. There is no condition evaluation between those two
    /// lists, so they are submitted as one atomic QuestManager batch.
    fn transition(
        &mut self,
        session: &DialogueSession,
        node: &DialogueNode,
        choice_effects: &[Effect],
        target: String,
        quests: &mut QuestManager,
        facts: &WorldFacts,
        update: &mut DialogueUpdate,
    ) -> Result<(), DialogueError> {
        let effects = node
            .on_exit
            .iter()
            .chain(choice_effects.iter())
            .cloned()
            .collect::<Vec<_>>();
        Self::apply_effects(
            session.speaker_target.as_deref(),
            quests,
            facts,
            &effects,
            update,
        )?;
        self.session
            .as_mut()
            .ok_or(DialogueError::SessionNotActive)?
            .current_node = target;
        self.run(update, quests, facts)
    }

    fn apply_effects(
        speaker_target: Option<&str>,
        quests: &mut QuestManager,
        facts: &WorldFacts,
        effects: &[Effect],
        update: &mut DialogueUpdate,
    ) -> Result<(), DialogueError> {
        if effects.is_empty() {
            return Ok(());
        }
        let mut batch = quests.apply_effects_with_facts(effects, facts)?;
        if let Some(target) = speaker_target {
            for animation in &mut batch.animations {
                if animation.speaker == "self" {
                    animation.speaker = target.to_string();
                }
            }
        }
        update.absorb(batch);
        Ok(())
    }

    /// Enter the current node, following guards and silent nodes until a line,
    /// choice, or ending is reached. Each iteration represents one node entry.
    fn run(
        &mut self,
        update: &mut DialogueUpdate,
        quests: &mut QuestManager,
        facts: &WorldFacts,
    ) -> Result<(), DialogueError> {
        const MAX_NODE_ENTRIES_PER_ACTION: usize = 1024;

        for _ in 0..MAX_NODE_ENTRIES_PER_ACTION {
            let Some(session) = self.session.as_ref().cloned() else {
                return Ok(());
            };
            if !session.active {
                return Ok(());
            }
            let node_id = session.current_node.clone();
            let speaker_target = session.speaker_target.clone();
            let node = node_for_session(&session)?;
            self.session
                .as_mut()
                .ok_or(DialogueError::SessionNotActive)?
                .history
                .push(node_id);

            let guard_met = node
                .guard
                .as_ref()
                .is_none_or(|condition| quests.evaluate_condition(condition, facts));
            if !guard_met {
                let next = node.fallback.clone().or_else(|| match &node.kind {
                    NodeKind::Line(line) => Some(line.next.clone()),
                    NodeKind::Effect(effect) => Some(effect.next.clone()),
                    _ => None,
                });
                if let Some(next) = next {
                    self.session
                        .as_mut()
                        .ok_or(DialogueError::SessionNotActive)?
                        .current_node = next;
                    continue;
                }
                self.finish(update, None, true)?;
                return Ok(());
            }

            if let NodeKind::Effect(effect_node) = &node.kind {
                // An effect node has no condition evaluation between its
                // entry, own, and exit effects, so make the whole silent node
                // one atomic QuestManager batch.
                let effects = node
                    .on_enter
                    .iter()
                    .chain(effect_node.effects.iter())
                    .chain(node.on_exit.iter())
                    .cloned()
                    .collect::<Vec<_>>();
                Self::apply_effects(speaker_target.as_deref(), quests, facts, &effects, update)?;
            } else {
                Self::apply_effects(
                    speaker_target.as_deref(),
                    quests,
                    facts,
                    &node.on_enter,
                    update,
                )?;
            }

            match &node.kind {
                NodeKind::Line(line) => {
                    let speaker = resolve_speaker(speaker_target.as_deref(), &line.speaker)?;
                    update.events.push(DialogueEvent::Line(DialogueLine {
                        session_id: session.session_id,
                        node_id: session.current_node.clone(),
                        speaker,
                        speaker_key: line.speaker.clone(),
                        text_key: line.text.clone(),
                        audio_id: line.audio.clone(),
                        viseme_track_id: line.viseme_track.clone(),
                        animation_clip: line.animation.clone(),
                        portrait: line.portrait.clone(),
                        auto_advance_ms: line.auto_advance_ms,
                    }));
                    return Ok(());
                }
                NodeKind::Choice(_) => return Ok(()),
                NodeKind::Branch(branch) => {
                    let target = branch
                        .arms
                        .iter()
                        .find(|arm| quests.evaluate_condition(&arm.condition, facts))
                        .map(|arm| arm.to.clone())
                        .or_else(|| node.fallback.clone());
                    let Some(target) = target else {
                        Self::apply_effects(
                            speaker_target.as_deref(),
                            quests,
                            facts,
                            &node.on_exit,
                            update,
                        )?;
                        self.finish(update, None, true)?;
                        return Ok(());
                    };
                    Self::apply_effects(
                        speaker_target.as_deref(),
                        quests,
                        facts,
                        &node.on_exit,
                        update,
                    )?;
                    self.session
                        .as_mut()
                        .ok_or(DialogueError::SessionNotActive)?
                        .current_node = target;
                }
                NodeKind::Effect(effect_node) => {
                    // Entry, own, and exit effects were applied atomically
                    // above; only the silent traversal remains.
                    self.session
                        .as_mut()
                        .ok_or(DialogueError::SessionNotActive)?
                        .current_node = effect_node.next.clone();
                }
                NodeKind::End(end) => {
                    Self::apply_effects(
                        speaker_target.as_deref(),
                        quests,
                        facts,
                        &node.on_exit,
                        update,
                    )?;
                    self.finish(update, Some(end.end_id.clone()), false)?;
                    return Ok(());
                }
            }
        }

        Err(DialogueError::TraversalLimit {
            tree_id: self
                .session
                .as_ref()
                .map(|session| session.tree_id.clone())
                .unwrap_or_default(),
        })
    }

    fn finish(
        &mut self,
        update: &mut DialogueUpdate,
        end_id: Option<String>,
        interrupted: bool,
    ) -> Result<(), DialogueError> {
        let session = self
            .session
            .as_mut()
            .ok_or(DialogueError::SessionNotActive)?;
        session.active = false;
        session.interrupted = interrupted;
        session.end_id = end_id.clone();
        update.events.push(DialogueEvent::Ended(DialogueEnded {
            session_id: session.session_id,
            tree_id: session.tree_id.clone(),
            end_id,
            interrupted,
        }));
        Ok(())
    }
}

fn node_for_session(session: &DialogueSession) -> Result<DialogueNode, DialogueError> {
    session
        .tree
        .nodes
        .get(&session.current_node)
        .cloned()
        .ok_or_else(|| DialogueError::UnknownNode {
            tree_id: session.tree_id.clone(),
            node_id: session.current_node.clone(),
        })
}

fn current_choice(session: &DialogueSession) -> Result<(DialogueNode, Vec<Choice>), DialogueError> {
    let node = node_for_session(session)?;
    let choices = match &node.kind {
        NodeKind::Choice(choice) => choice.choices.clone(),
        _ => {
            return Err(DialogueError::NotChoice {
                node_id: session.current_node.clone(),
            });
        }
    };
    Ok((node, choices))
}

fn choice_options(
    choices: &[Choice],
    quests: &QuestManager,
    facts: &WorldFacts,
) -> Vec<(usize, DialogueChoice)> {
    choices
        .iter()
        .enumerate()
        .filter_map(|(index, choice)| {
            let condition_met = choice
                .condition
                .as_ref()
                .is_none_or(|condition| quests.evaluate_condition(condition, facts));
            if !condition_met && choice.style != ChoiceStyle::Disabled {
                return None;
            }
            let selectable = condition_met;
            let disabled_reason = if !selectable && choice.style == ChoiceStyle::Disabled {
                choice.disabled_reason.clone()
            } else {
                None
            };
            Some((
                index,
                DialogueChoice {
                    id: choice.id.clone(),
                    text: choice.text.clone(),
                    style: choice.style,
                    selectable,
                    disabled_reason,
                },
            ))
        })
        .collect()
}

fn resolve_speaker(target: Option<&str>, speaker: &str) -> Result<String, DialogueError> {
    match speaker {
        "player" | "narrator" => Ok(speaker.to_string()),
        "self" => target
            .map(str::to_string)
            .ok_or_else(|| DialogueError::MissingSpeakerTarget(speaker.to_string())),
        // Explicit NPC definitions are resolved by the presentation adapter;
        // their stable ids need no runtime body/entity lookup here.
        id if id.starts_with("npc.") => Ok(id.to_string()),
        // Station and other hailable speaker keys use the hail binding.
        _ => target
            .map(str::to_string)
            .ok_or_else(|| DialogueError::MissingSpeakerTarget(speaker.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quests::{
        BranchArm, BranchNode, ChoiceNode, Condition, EffectKind, EndNode, LineNode, Objective,
        ObjectiveKind, QuestAction, QuestDef, QuestStage, QuestState,
    };

    fn quest_def() -> QuestDef {
        QuestDef::new(
            "haul",
            "Haul ore",
            vec![QuestStage::new(
                "load",
                vec![Objective::new(
                    "loaded",
                    ObjectiveKind::Flag {
                        flag: "haul.loaded".to_string(),
                    },
                )],
            )],
        )
    }

    fn offered_manager() -> QuestManager {
        let mut manager = QuestManager::new(vec![quest_def()]).unwrap();
        manager
            .apply_effects(&[Effect::new(EffectKind::Quest {
                quest: "haul".to_string(),
                action: QuestAction::Offer,
            })])
            .unwrap();
        manager
    }

    fn sample_tree() -> DialogueTree {
        let mut nodes = BTreeMap::new();
        nodes.insert(
            "greet".to_string(),
            DialogueNode::new(NodeKind::Line(LineNode::new(
                "self",
                "dialogue.greet",
                "menu",
            ))),
        );

        let mut accept = Choice::new("accept", "dialogue.accept", "accepted");
        accept.condition = Some(Condition::Flag {
            name: "dialogue.allowed".to_string(),
            value: true,
        });
        accept.style = ChoiceStyle::Disabled;
        accept.disabled_reason = Some("dialogue.requires_permission".to_string());
        accept.effects = vec![
            Effect::new(EffectKind::Quest {
                quest: "haul".to_string(),
                action: QuestAction::Accept,
            }),
            Effect::new(EffectKind::SetFlag {
                name: "haul.accepted".to_string(),
                value: true,
            }),
        ];
        let mut hidden = Choice::new("hidden", "dialogue.hidden", "hidden");
        hidden.condition = Some(Condition::Flag {
            name: "dialogue.hidden".to_string(),
            value: true,
        });
        hidden.style = ChoiceStyle::Hidden;
        nodes.insert(
            "menu".to_string(),
            DialogueNode::new(NodeKind::Choice(ChoiceNode {
                choices: vec![
                    accept,
                    hidden,
                    Choice::new("leave", "dialogue.leave", "bye"),
                ],
            })),
        );
        for (node_id, next, end_id) in [
            ("accepted", "end_accepted", "accepted"),
            ("hidden", "end_hidden", "hidden"),
            ("bye", "end_bye", "bye"),
        ] {
            nodes.insert(
                node_id.to_string(),
                DialogueNode::new(NodeKind::Line(LineNode::new(
                    "npc.mara",
                    format!("dialogue.{node_id}"),
                    next,
                ))),
            );
            nodes.insert(
                format!("end_{end_id}"),
                DialogueNode::new(NodeKind::End(EndNode::new(end_id))),
            );
        }
        DialogueTree::new("sample", "greet", nodes)
    }

    #[test]
    fn sample_conversation_gates_choices_and_applies_quest_effects() {
        let mut runtime = DialogueRuntime::from_trees(vec![sample_tree()]).unwrap();
        let mut quests = offered_manager();
        quests
            .apply_effects(&[Effect::new(EffectKind::SetFlag {
                name: "dialogue.allowed".to_string(),
                value: true,
            })])
            .unwrap();
        let facts = WorldFacts::default();

        let opened = runtime
            .hail_tree("sample", None, "station.veyra_dock", &mut quests, &facts)
            .unwrap();
        assert_eq!(opened.session_id, 1);
        assert!(matches!(
            opened.events.first(),
            Some(DialogueEvent::Opened(_))
        ));
        assert!(matches!(
            opened.events.get(1),
            Some(DialogueEvent::Line(line)) if line.speaker == "station.veyra_dock"
        ));
        assert_eq!(runtime.session().unwrap().current_node, "greet");
        runtime.advance(&mut quests, &facts).unwrap();
        assert_eq!(runtime.session().unwrap().current_node, "menu");

        let visible = runtime.choices(&quests, &facts).unwrap();
        assert_eq!(
            visible
                .iter()
                .map(|choice| choice.id.as_str())
                .collect::<Vec<_>>(),
            vec!["accept", "leave"]
        );

        quests
            .apply_effects(&[Effect::new(EffectKind::SetFlag {
                name: "dialogue.allowed".to_string(),
                value: false,
            })])
            .unwrap();
        let locked = runtime.choices(&quests, &facts).unwrap();
        assert!(!locked[0].selectable);
        assert_eq!(
            locked[0].disabled_reason.as_deref(),
            Some("dialogue.requires_permission")
        );
        assert!(matches!(
            runtime.select_choice(0, &mut quests, &facts),
            Err(DialogueError::ChoiceDisabled(id)) if id == "accept"
        ));
        assert_eq!(quests.runtime().quest_state("haul"), QuestState::Offered);

        quests
            .apply_effects(&[Effect::new(EffectKind::SetFlag {
                name: "dialogue.allowed".to_string(),
                value: true,
            })])
            .unwrap();
        runtime.select_choice(0, &mut quests, &facts).unwrap();
        assert_eq!(runtime.session().unwrap().current_node, "accepted");
        assert_eq!(quests.runtime().quest_state("haul"), QuestState::Active);
        assert!(quests.runtime().flags["haul.accepted"]);

        let ended = runtime.advance(&mut quests, &facts).unwrap();
        assert!(matches!(
            ended.events.last(),
            Some(DialogueEvent::Ended(end))
                if end.end_id.as_deref() == Some("accepted") && !end.interrupted
        ));
        assert!(!runtime.session().unwrap().active);
    }

    fn branch_tree() -> DialogueTree {
        let mut nodes = BTreeMap::new();
        let mut route = DialogueNode::new(NodeKind::Branch(BranchNode {
            arms: vec![BranchArm::new(
                Condition::Flag {
                    name: "route".to_string(),
                    value: true,
                },
                "guarded",
            )],
        }));
        route.fallback = Some("fallback".to_string());
        route.on_enter = vec![Effect::new(EffectKind::SetVar {
            name: "order".to_string(),
            value: 1,
        })];
        route.on_exit = vec![Effect::new(EffectKind::AddVar {
            name: "order".to_string(),
            delta: 1,
        })];
        nodes.insert("route".to_string(), route);

        let mut guarded = DialogueNode::new(NodeKind::Line(LineNode::new(
            "narrator",
            "dialogue.guarded",
            "wrong",
        )));
        guarded.guard = Some(Condition::Flag {
            name: "show_guarded".to_string(),
            value: true,
        });
        guarded.fallback = Some("fallback".to_string());
        guarded.on_enter = vec![Effect::new(EffectKind::SetFlag {
            name: "guarded.entered".to_string(),
            value: true,
        })];
        guarded.on_exit = vec![Effect::new(EffectKind::SetFlag {
            name: "guarded.exited".to_string(),
            value: true,
        })];
        nodes.insert("guarded".to_string(), guarded);

        let mut fallback = DialogueNode::new(NodeKind::Line(LineNode::new(
            "narrator",
            "dialogue.fallback",
            "end",
        )));
        fallback.on_enter = vec![Effect::new(EffectKind::AddVar {
            name: "order".to_string(),
            delta: 1,
        })];
        fallback.on_exit = vec![Effect::new(EffectKind::AddVar {
            name: "order".to_string(),
            delta: 1,
        })];
        nodes.insert("fallback".to_string(), fallback);

        let mut wrong = DialogueNode::new(NodeKind::Line(LineNode::new(
            "narrator",
            "dialogue.wrong",
            "wrong_end",
        )));
        wrong.on_enter = vec![Effect::new(EffectKind::SetFlag {
            name: "wrong.entered".to_string(),
            value: true,
        })];
        nodes.insert("wrong".to_string(), wrong);
        nodes.insert(
            "wrong_end".to_string(),
            DialogueNode::new(NodeKind::End(EndNode::new("wrong"))),
        );

        let mut end = DialogueNode::new(NodeKind::End(EndNode::new("done")));
        end.on_enter = vec![Effect::new(EffectKind::AddVar {
            name: "order".to_string(),
            delta: 1,
        })];
        end.on_exit = vec![Effect::new(EffectKind::AddVar {
            name: "order".to_string(),
            delta: 1,
        })];
        nodes.insert("end".to_string(), end);
        DialogueTree::new("branch", "route", nodes)
    }

    #[test]
    fn branches_and_failed_guards_skip_silently_in_order() {
        let mut runtime = DialogueRuntime::from_trees(vec![branch_tree()]).unwrap();
        let mut quests = QuestManager::default();
        quests
            .apply_effects(&[Effect::new(EffectKind::SetFlag {
                name: "route".to_string(),
                value: true,
            })])
            .unwrap();
        let facts = WorldFacts::default();

        runtime
            .hail_tree("branch", None, "npc.mara", &mut quests, &facts)
            .unwrap();
        assert_eq!(runtime.session().unwrap().current_node, "fallback");
        assert_eq!(quests.runtime().variables["order"], 3);
        assert!(!quests.runtime().flags.contains_key("guarded.entered"));
        assert!(!quests.runtime().flags.contains_key("guarded.exited"));
        assert!(!quests.runtime().flags.contains_key("wrong.entered"));

        runtime.advance(&mut quests, &facts).unwrap();
        assert_eq!(quests.runtime().variables["order"], 6);
        assert_eq!(runtime.session().unwrap().end_id.as_deref(), Some("done"));
    }

    fn cancel_tree(suppress_exit: bool) -> DialogueTree {
        let mut nodes = BTreeMap::new();
        let mut line = DialogueNode::new(NodeKind::Line(LineNode::new(
            "narrator",
            "dialogue.cancel",
            "end",
        )));
        line.on_exit = vec![Effect::new(EffectKind::SetFlag {
            name: "cancel.exited".to_string(),
            value: true,
        })];
        line.no_exit_on_cancel = suppress_exit;
        nodes.insert("line".to_string(), line);
        nodes.insert(
            "end".to_string(),
            DialogueNode::new(NodeKind::End(EndNode::new("done"))),
        );
        DialogueTree::new("cancel", "line", nodes)
    }

    #[test]
    fn cancel_runs_exit_effects_unless_suppressed() {
        for suppress_exit in [false, true] {
            let mut runtime =
                DialogueRuntime::from_trees(vec![cancel_tree(suppress_exit)]).unwrap();
            let mut quests = QuestManager::default();
            let facts = WorldFacts::default();
            runtime
                .hail_tree("cancel", None, "npc.mara", &mut quests, &facts)
                .unwrap();
            let update = runtime.cancel(&mut quests, &facts).unwrap();
            assert_eq!(
                quests.runtime().flags.contains_key("cancel.exited"),
                !suppress_exit
            );
            assert!(runtime.session().unwrap().interrupted);
            assert!(matches!(
                update.events.last(),
                Some(DialogueEvent::Ended(end)) if end.interrupted && end.end_id.is_none()
            ));
        }
    }

    fn end_tree(tree_id: &str, end_id: &str) -> DialogueTree {
        let mut nodes = BTreeMap::new();
        nodes.insert(
            "end".to_string(),
            DialogueNode::new(NodeKind::End(EndNode::new(end_id))),
        );
        DialogueTree::new(tree_id, "end", nodes)
    }

    #[test]
    fn hailing_selects_docked_content_and_checks_range() {
        let mut runtime = DialogueRuntime::from_trees(vec![
            end_tree("remote", "remote_done"),
            end_tree("docked", "docked_done"),
        ])
        .unwrap();
        let mut quests = QuestManager::default();
        let binding = HailableBinding::new("station.veyra_dock", "remote")
            .with_docked_tree("docked")
            .with_range(100.0);
        let mut facts = WorldFacts::default();
        facts
            .distances_m
            .insert("station.veyra_dock".to_string(), 50.0);

        let remote = runtime.hail(&binding, &mut quests, &facts).unwrap();
        assert!(matches!(
            remote.events.last(),
            Some(DialogueEvent::Ended(end)) if end.end_id.as_deref() == Some("remote_done")
        ));

        facts.docked_with = Some("station.veyra_dock".to_string());
        let docked = runtime.hail(&binding, &mut quests, &facts).unwrap();
        assert!(matches!(
            docked.events.last(),
            Some(DialogueEvent::Ended(end)) if end.end_id.as_deref() == Some("docked_done")
        ));

        facts.docked_with = None;
        facts
            .distances_m
            .insert("station.veyra_dock".to_string(), 101.0);
        assert!(matches!(
            runtime.hail(&binding, &mut quests, &facts),
            Err(DialogueError::HailOutOfRange { .. })
        ));
    }
}
