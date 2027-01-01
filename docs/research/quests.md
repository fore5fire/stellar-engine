# Research brief: Quests, dialogue trees, factions, relationships, and hailing

Status: decision-grade recommendation, pre-implementation. No engine code.
Audience: implementer of the quest/dialogue plugin (engine) and the first
quest content pack (demo/game). Subordinate to the frozen contracts in
ADR-0001 (crate split), ADR-0006 (contacts/attachments/docking), and
ADR-0007 (versioned snapshot sections). Where this brief and those
documents disagree, they win and the disagreement is flagged.

Inputs read: `requirements.md` (quests, dialogue trees, factions,
relationships, hailing ships and stations; scanning, mining, combat),
`docs/PLAN-v0.2.md` (docking is an `Attachment` constraint; save/load via
typed `SnapshotSection`s; no game types in the engine),
`docs/architecture.md`, `docs/adr/0006-contacts-and-attachments.md`,
`docs/adr/0007-snapshot-schema.md`,
`crates/stellar-engine/src/{lib.rs, snapshot.rs}`,
`crates/stellar-demo/src/main.rs`.

Current state (verified, not assumed): **none of this exists.** There is no
quest, dialogue, faction, reputation, hailing, scanning, mining, or combat
code in any crate, and no event/message bus between systems. This brief
therefore specifies the seams those future systems must use, not a
refactoring of existing code.

---

## 0. Recommendation in one paragraph

Put a **pure, data-driven quest/dialogue core in `stellar-engine`** (no
game types, no I/O, no `Transform`s) with a thin Bevy plugin around it,
and put **all content and all system bindings in the demo/game**. Dialogue
trees and quests are JSON definitions: nodes carry a speaker, a
localisation key, structured conditions, and structured effects — never
code, never string expressions. Quest progress is driven exclusively by a
**typed message (event) bus**: scanning, mining, docking, and combat
plugins emit events; only the quest manager mutates quest state.
Reputation is a clamped integer per (player, faction), with faction–faction
propagation as a damped, data-driven matrix. Hailing is a dialogue entry
point bound to a physics `BodyId` at runtime, gated by f64 distance and
docking state — never by render transforms. Voice/lip-sync/animation are
optional, presentation-only hooks fired as messages alongside each line;
dialogue logic must run identically with no audio and no rigged model.
Save state rides ADR-0007 as a single `"quests"` `SnapshotSection`.

---

## 1. The data-driven rule (load-bearing)

> **If an author can change it by editing JSON, it is data. If it needs a
> code change, it is a new system capability, and it arrives as a new
> condition/effect/event variant — never as a special case inside
> content.** Content never names Rust types, function paths, `Entity`s,
> or `BodyId`s. Runtime identities are resolved at spawn/hail time from
> stable string IDs (`quest.<id>`, `dlg.<tree>.<node>`, `faction.<id>`,
> `npc.<id>`, `station.<id>`).

Consequences:

1. **Definitions are immutable; instances are state.** A `QuestDef` /
   dialogue tree is loaded once and never mutated. All progress lives in
   a separate `QuestInstance` / `ReputationState` / `VariableStore`
   (see §3, §5). This is exactly the ADR-0007 split (physics `world` vs.
   demo section) applied to gameplay.
2. **Conditions and effects are closed, structured enums** (§2.4, §3.3).
   An expression language (`"rep > 20 and flag"`) is rejected: it is
   unvalidatable without an evaluator, unlocalisable, and invites content
   to encode logic the engine cannot test. New predicates are added as
   variants with tests.
3. **One writer.** Only the quest-manager system mutates quest instances,
   variables, and reputation. Dialogue effects, event handlers, and UI
   all *request* transitions through the manager. No system reaches into
   quest state directly — the same discipline ADR-0006 imposes on
   `PhysicsWorld` (no one writes `Transform`s).
4. **Everything testable headless.** Condition evaluation, state-machine
   transitions, event→objective counting, reputation clamping, and
   content validation are pure functions over data. Bevy systems are
   adapters that translate messages into manager calls.

---

## 2. Dialogue trees as data

### 2.1 Node model

A dialogue tree is a directed graph of nodes. Exactly one node kind per
node (discriminated by `kind`); a node may carry `on_enter` / `on_exit`
effect lists (§2.4) regardless of kind.

| Kind | Meaning |
|---|---|
| `line` | Speaker line. Fields: `speaker` (NPC/station id or `player`/`narrator`), `text` (localisation key), optional `audio`, `viseme_track`, `animation`, `portrait`, `auto_advance_ms`. Advances on input, or after `auto_advance_ms` if set. |
| `choice` | Player branch point. Ordered `choices[]`; each choice has `text`, `to` (node id), optional `if` condition, optional `style` (`normal` / `disabled` / `hidden`), optional `effects`. |
| `branch` | Silent conditional fork. Ordered `arms[]` of `{ if, to }`; first passing arm wins. No passing arm → `fallback` node id, or end dialogue if absent. |
| `effect` | Runs `effects[]`, then moves to `next`. No UI. Used for quest offer/accept, rewards, flag sets mid-conversation. |
| `end` | Closes the dialogue, firing `DialogueEnded { tree, end_id }`. `end_id` distinguishes "accepted", "declined", "hostile" endings. |

Linear flow uses `next`; branching uses `choices`/`branch`. Cycles are
legal (re-ask, return-to-menu) — the validator (§7) warns on *unreachable*
nodes, not on cycles.

### 2.2 Choice visibility

- `hidden`: choice is not rendered when its condition fails.
- `disabled`: rendered but greyed, with an optional `disabled_reason` key
  (e.g. "Requires rank Trusted"). Use this for "show the player what
  they're locked out of"; use `hidden` for secrets.
- Default when no `if` is present: always visible.

### 2.3 Runtime

A `DialogueSession` is transient runtime state (not saved; see §8):

```
session: { tree_id, current_node, history: [node_id], speaker_target:
           HailableRef, started_at_sim_time, interrupted: bool }
```

- Opening a dialogue is a manager call: `open(tree_id, entry_node,
  target)`. Entry conditions on the tree itself are checked first
  (e.g. tree only opens while quest is `offered`).
- Advancing runs `on_exit` effects of the current node, evaluates the
  next node's `if` guard (if a `line` is guarded and fails, the runner
  follows the node's `fallback`/`next` chain rather than showing an
  invalid line), then runs `on_enter` effects.
- Effects are applied **atomically at node entry**, in listed order,
  and may themselves emit messages (e.g. `QuestOffered`). A dialogue
  that offers a quest and one that accepts it are the same mechanism:
  an `effect` node calling `quest.offer` / `quest.accept`.
- Interruption (player cancels, hail target destroyed, undock during a
  station dialogue): the session closes with `interrupted = true`;
  effects already applied stay applied (no rollback — dialogue is a
  conversation, not a transaction). `on_exit` of the current node runs
  on cancel unless the node sets `no_exit_on_cancel`.
- Player input is abstracted as a `DialogueIntent` (advance, select
  choice index) — the same pattern PLAN-v0.2 mandates for
  `ShipIntent`: keyboard, mouse, and gamepad all write the same intent
  resource, so a fully controller-native dialogue UI is possible
  without a second code path (requirements: Xbox controller, never
  worse).

### 2.4 Conditions and effects (closed enums)

Conditions are trees over named predicates; effects are lists of
primitive operations. All reference IDs, not objects.

```jsonc
// Condition — one of:
{ "all": [ <cond>, ... ] }                       // logical AND (empty = true)
{ "any": [ <cond>, ... ] }                       // logical OR
{ "not": <cond> }
{ "flag": "survey.intro_seen", "is": true }      // variable bool
{ "var": "survey.scans", "gte": 2 }              // numeric compare: eq/ne/lt/lte/gte/gt
{ "quest": "first_survey", "state": "active" }   // state: offered/active/complete/failed/unavailable
{ "quest_stage": "first_survey", "gte": 1 }      // stage index, -1 = not started
{ "reputation": "veyra_authority", "gte": 20 }   // player -> faction, integer
{ "faction_band": "veyra_authority", "in": ["trusted", "ally"] }
{ "npc_affinity": "npc.mara", "gte": 10 }
{ "has_item": "sample_ore", "count": 3 }
{ "docked_with": "station.veyra_dock" }          // attachment state, via ADR-0006
{ "near": "station.veyra_dock", "within_m": 50000 } // f64 distance, physics space
{ "has_quest": "first_survey" }                  // offered or active
```

```jsonc
// Effect — applied in order on node entry / choice selection:
{ "set_flag": "survey.intro_seen", "value": true }
{ "set_var": "survey.choice", "value": "help" }
{ "add_var": "survey.scans", "delta": 1 }
{ "reputation": "veyra_authority", "delta": 5 }
{ "npc_affinity": "npc.mara", "delta": 3 }
{ "quest": "first_survey", "do": "offer" }       // offer | accept | decline | complete | fail | abandon
{ "quest_stage": "first_survey", "advance": true }
{ "grant": { "item": "sample_ore", "count": 1 } }
{ "grant": { "credits": 500 } }
{ "give_item": { "item": "scanner_mk2", "count": 1 } }
{ "spawn_message": "custom", "payload": { ... } } // escape hatch for game systems; see §4
{ "play_animation": { "speaker": "self", "clip": "nod" } } // presentation-only, §6
```

Rules:

- `reputation` / `npc_affinity` effects route through the reputation
  system (§5), which clamps and propagates. Effects never write the
  scalar directly.
- `quest.*` effects route through the state machine (§3.2); an illegal
  transition (e.g. `accept` on a `complete` quest) is a no-op with a
  debug warning, never a panic — content bugs must not crash the game.
- Numeric variables are integers (`i64`). Floats in dialogue/quest
  data are a smell: they imply tuning the engine can't validate.
- Effects referencing unknown quests/factions/flags are a **load-time
  validation error** (§7), not a runtime surprise.

---

## 3. Quest state machine

### 3.1 States

```
        offer (guard: prereqs, reputation, flags)
  unavailable ───────────────► offered
       ▲                          │ accept │ decline
       │                          ▼        ▼
       │                        active ──► offered (decline: stays offerable)
       │                          │
       │              complete    │    fail (objective failed / deadline /
       │                          │    target destroyed / quest.fail effect)
       │                          ▼    ▼
       │                       complete   failed
       │                          │    (repeatable quests return to
       └───────── reset ─────────┘     unavailable after cooldown, if authored)
```

States: `unavailable` (prereqs unmet / not yet discovered), `offered`
(giver has offered, player hasn't accepted), `active` (accepted, has a
current stage), `complete`, `failed`. The required
`offered -> active -> complete/failed` spine is the core; `unavailable`
is needed so the UI can distinguish "not yet" from "available to hail
for an offer", and `decline` is a transition that stays in `offered`
(PLAN/Parlance pattern: accept moves, decline does not).

### 3.2 Transitions — the only legal edges

| From | To | Trigger | Guard |
|---|---|---|---|
| `unavailable` | `offered` | `quest.offer` effect / auto-offer on hail when `offer.when` passes | prereqs (§3.3), `offer.when` condition |
| `offered` | `active` | `quest.accept` effect | none beyond state |
| `offered` | `offered` | `quest.decline` effect | — (records decline; may set `declined_at` for cooldown content) |
| `active` | `complete` | all stages done, or `quest.complete` effect | final stage objectives all satisfied |
| `active` | `failed` | `quest.fail` effect, deadline passed, `fail_when` condition true, protected target destroyed | — |
| `complete` / `failed` | `unavailable` | `quest.reset` effect, or repeatable cooldown elapses | `repeatable: true` + `cooldown_s` |

Only the quest manager performs transitions, only along these edges,
and each transition is atomic: state change + effects + one
`QuestChanged` message. Self-transitions and reverse transitions
(`active -> offered`) are rejected. Re-accepting a `complete` quest is
rejected unless `repeatable`.

### 3.3 Definition shape

```jsonc
{
  "schema_version": 1,
  "id": "first_survey",
  "title": "First Survey of Veyra",
  "giver": "station.veyra_dock",          // hailable id; dialogue offers it
  "prerequisites": [ { "quest": "tutorial_dock", "state": "complete" } ],
  "offer": { "dialogue": "veyra_dock.intro", "entry": "offer" },
  "repeatable": false,
  "fail_when": { "quest": "raid_veyra", "state": "active" },  // optional
  "deadline_s": 86400,                    // optional, sim-time based
  "stages": [ /* §3.4, ordered */ ],
  "rewards": [
    { "credits": 500 },
    { "reputation": { "veyra_authority": 10 } },
    { "item": { "id": "survey_badge", "count": 1 } }
  ],
  "on_complete": [ /* effects */ ],
  "on_fail": [ /* effects */ ]
}
```

Stages are **sequential**: stage `n+1` unlocks when stage `n`'s
objectives are all satisfied. Objectives within a stage are **parallel**
(all must complete). A quest instance stores `{ state, stage_index,
objective_progress: { objective_id: count }, started_at, completed_at }`.
`quest_stage >= n` conditions (§2.4) read this.

### 3.4 Objective types

Each objective: `{ id, type, target, count, ... }`. `target` is a
**tag/role**, not a `BodyId` — e.g. `"planet:veyra"`, `"station:veyra_dock"`,
`"resource:iron_ore"`, `"faction:drifters"` — resolved against the
spawned world at runtime. This is what keeps content independent of
`next_id` allocation order (ADR-0007's stable-generation-order concern
applies to physics, not to quest identity).

| Type | Satisfied by (message, §4) | Notes |
|---|---|---|
| `scan` | `ScanCompleted { target_tag, resolution }` | One per distinct target body; duplicate scans of the same body do not double-count (instance tracks scanned `BodyId`s). |
| `mine` | `ResourceCollected { resource, amount }` | Counts amount, not events; `count` is total units. |
| `dock` | `Docked { carrier_tag, port }` | From the ADR-0006 attachment layer. Undocking does not un-complete it. |
| `talk` | `DialogueEnded { tree, end_id }` with `end_id` match | "Speak to X about Y" = dialogue reached the right ending. |
| `kill` | `ShipDestroyed { victim_tag, attacker }` | Only when `attacker` is the player ship. `protect: true` inverts: victim destroyed → quest fails. |
| `damage` | `CombatDamaged { target_tag, amount }` | Cumulative damage to a target, for "disable, don't destroy". |
| `reach` | polled: ship within `within_m` (f64) of `target_tag` | The one polled objective type; polling is cheap (one distance check per active quest). |
| `deliver` | checked on `Docked` / `DialogueEnded`: cargo contains `item × count` | Consumes the cargo on completion (effect), or not — authored via `consume: true/false`. |
| `flag` | a `set_flag` effect from dialogue | "Decide to help" quests. |

Objective completion is **event-counted, not state-polled** (except
`reach`), so warp, pause, and save/load cannot skip or double-fire
progress. Counters are capped at `count`; over-completion events are
ignored, not stored.

---

## 4. Runtime architecture and the event bus

### 4.1 Where it lives

- `stellar-engine::quests` — pure data types (`QuestDef`, dialogue
  nodes, conditions, effects), the state machine, condition/effect
  evaluation, reputation math, and content validation. No Bevy
  dependency for the core logic where avoidable; the Bevy plugin
  (`QuestPlugin`) adds resources, message readers, and UI adapters.
- `stellar-demo` (or first game) — `content/quests/*.json`,
  `content/dialogue/*.json`, `content/factions.json`,
  `content/npcs.json`, and the *bindings*: which spawned body is
  `station.veyra_dock`, which ship is a `kill` target, which scanner
  emits `ScanCompleted`. The engine never knows what a "station" is.

### 4.2 One bus, typed messages (Bevy 0.20 `Message`, formerly `Event`)

Bevy 0.20 renamed `Event` → `Message` (see
`docs/research/gamepad.md` §2.4). All cross-system communication for
gameplay goes through messages; systems never call each other directly.

**Produced by other systems (quest manager only reads):**

```
ScanCompleted      { scan_id, body_id, target_tag, kind, resolution }
ResourceCollected  { resource, amount, body_id }
Docked             { ship_id, carrier_id, carrier_tag, port_id }
Undocked           { ship_id, carrier_id, carrier_tag }
ShipDestroyed      { victim_id, victim_tag, victim_faction, attacker_id }
CombatDamaged      { target_id, target_tag, amount, attacker_id }
Hailed             { target_id, target_tag, hailable_id }
```

**Produced by the quest/dialogue manager (others only read):**

```
DialogueOpened     { tree_id, target_id, session_id }
DialogueLine       { session_id, node_id, speaker, text_key, audio_id, viseme_track_id, animation_clip }
DialogueEnded      { session_id, tree_id, end_id, interrupted }
QuestChanged       { quest_id, from, to, stage }
ObjectiveUpdated   { quest_id, objective_id, progress, target }
ReputationChanged  { faction_id, from, to, cause }
HailAvailable      { hailable_id, target_id }   // range/dock state changed
```

Rules:

- **Producers are authoritative about their domain.** Only the docking
  layer emits `Docked` (it owns attachments); only the scanner emits
  `ScanCompleted`. The quest manager never inspects `PhysicsWorld` for
  objective progress — except the `reach` poll, which reads positions
  through the same f64 path as everything else and never writes state.
- **Idempotency by event identity.** Producers include a monotonic
  `seq` (or a stable `scan_id`/`event_id`) where duplicates are
  possible (network replay, respawn). The manager dedupes on
  `(producer, seq)` for counting objectives. A duplicate event is
  dropped, never double-counted.
- **No message may carry a `Transform`.** Messages carry `BodyId`s and
  tags; consumers resolve positions in f64 from `PhysicsWorld` if they
  need them. Render-local f32 never enters gameplay state (ADR-0002).
- **Order of work per frame:** physics substeps → producer systems
  (docking, scanning, combat) emit messages → quest manager drains
  messages in emission order → dialogue UI reads session state.
  `QuestChanged`/`ObjectiveUpdated` are emitted in the same drain, so
  HUD updates are one frame behind at worst and never observe a
  half-applied transition.

### 4.3 Single-writer enforcement

The quest manager is the only system holding `ResMut<QuestState>`.
Dialogue effects are evaluated by the manager when a session advances;
UI buttons write `DialogueIntent`, not state. This mirrors the
`ShipIntent` refactor in PLAN-v0.2 §2.2 and the one-writer rule for
`PhysicsWorld` — it is what makes the save section (§8) trustworthy.

---

## 5. Factions, reputation, and relationships

### 5.1 Two different things, kept apart

- **Reputation** — player → faction: one `i32`, clamped to
  `[-100, 100]`, stored in `ReputationState`. Integer, not float:
  thresholds are authored as integers and clamping is exact.
- **Relationship** — player → NPC (and NPC → NPC, later): a per-NPC
  `affinity: i32` plus a `trust` flag set by dialogue. NPCs default to
  their faction's reputation for *gating* (e.g. a station refuses
  docking to a `hostile` player), but NPC-specific affinity overrides
  for *personal* choices ("Mara vouches for you"). Conflating the two
  makes every NPC just a faction proxy; keeping them apart costs one
  map.

### 5.2 Bands are derived, never stored

```jsonc
// content/factions.json
{ "id": "veyra_authority", "name": "Veyra Authority",
  "bands": [
    { "id": "hostile", "gte": -100, "lt": -40 },
    { "id": "wary",    "gte": -40,  "lt": -10 },
    { "id": "neutral", "gte": -10,  "lt": 10 },
    { "id": "trusted", "gte": 10,   "lt": 40 },
    { "id": "ally",    "gte": 40,   "lt": 101 }
  ],
  "relations": {           // static faction -> faction stance
    "drifters": { "stance": "hostile", "propagation": 0.5 }
  } }
```

`faction_band` conditions (§2.4) evaluate the band from the scalar at
use time. Bands gate: dialogue choices, quest offers, vendor prices
(future), docking refusal (`hostile` → hailing returns a refusal
dialogue, §6.3), and NPC attack-on-sight (future combat).

### 5.3 Propagation, damped and acyclic

When reputation with faction A changes by Δ, each faction B with a
`relations` entry from A receives `round(Δ × propagation)`, **once**,
with no recursive propagation (B's change does not propagate to C).
This keeps the effect local, predictable, and testable — the
"weighted graph with ripple" idea from the literature, deliberately
truncated at depth 1 to avoid feedback loops and surprise
(`round()` to integer, clamp each result, `|propagation| ≤ 1` enforced
by the validator). Propagation is data (`relations`), so authors tune
politics without code.

### 5.4 NPC definitions

```jsonc
{ "id": "npc.mara", "name": "Mara Voss", "faction": "veyra_authority",
  "role": "quartermaster", "default_affinity": 0,
  "dialogue": { "default": "mara.greeting", "docked": "mara.docked" },
  "voice": "voice.mara" }
```

`voice` is an opaque asset key for §6; affinity starts at
`default_affinity`, reputation effects on the NPC's faction do **not**
auto-change affinity (and vice versa) — authors write both effects
explicitly when they want coupling.

---

## 6. Hailing ships and stations

### 6.1 Hailable targets

A `Hailable` binding (game-side, not engine) attaches to a spawned
body: `{ hailable_id, body_id, kind: ship|station, npc_id?, dialogue
entry, range_m, requires_docked?, cooldown_s }`. Hailing is an
**entry point into a dialogue tree**, not a separate system: the hail
UI lists in-range hailable targets; selecting one opens the tree whose
entry node is chosen by state (docked vs. remote, quest state,
reputation band).

- **Range check is f64 from `PhysicsWorld`:** distance between the
  player ship's barycentric position and the target's. `range_m` is
  authored per target (stations: generous, e.g. 50,000 m; ships: e.g.
  5,000 m). The check runs in a system that emits `HailAvailable` /
  removes it when the target leaves range or is destroyed.
- **Docked hailing:** when `Docked` fires, station NPCs become
  `requires_docked` hailables with `range_m: 0` semantics — the dock
  menu *is* dialogue trees. Undocking closes any open docked session
  (`interrupted`) and removes docked hailables.
- **Priority/cooldown:** only one dialogue session at a time. Hailing
  a second target while a session is open queues the request (or
  refuses with a HUD note, authored per `Hailable`). Per-target
  cooldown prevents spam-hailing the same NPC for repeatable rewards.

### 6.2 Ship-to-ship hailing

Ships are ordinary bodies with `Kind::Ship` (ADR-0006); a hostile or
neutral ship that is hailable opens a dialogue whose `end_id`s can
include `hostile` — the dialogue's `on_exit`/`on_complete` effects may
`spawn_message` a `CombatEngage` request to the (future) combat
system. Dialogue never damages ships directly; it requests.

### 6.3 Refusal is content, not a special case

If `reputation` band is `hostile`, the hailable's entry resolves to a
`refusal` tree (authored, e.g. "We don't take your kind here") that
ends with `end_id: "refused"` and no effects. No code branch on
band; the band is just a condition on the entry node (§2.4).

---

## 7. Content authoring without engineering

- **Packs are directories of JSON**: `content/quests/*.json`,
  `content/dialogue/*.json`, `content/factions.json`,
  `content/npcs.json`. One quest per file; dialogue trees grouped by
  actor. Authors edit JSON and reload; no Rust, no rebuild.
- **A validator runs before the game does:**
  `stellar-demo --validate-content` (headless, CI-friendly) checks:
  duplicate ids; dangling references (node `to`/`next`, quest ids in
  effects/conditions, faction/NPC ids, dialogue `entry` nodes);
  condition/effect variants and field types; band ranges cover
  `[-100, 100]` without gaps/overlaps; `|propagation| ≤ 1`;
  prerequisite cycles; unreachable nodes (warning); quests whose
  stages reference unknown objective types. Loading invalid content
  is a typed error naming the file and field — never a silent skip.
- **Localisation by key, never inline text.** `text` fields are keys
  (`dialogue.mara.greeting_1`); a `strings/` table maps keys to text.
  This is what makes dialogue reviewable and translatable without
  touching the tree structure.
- **Templates + one worked example** ship with the first pack: a
  survey quest (§9) exercising hail → dialogue → scan → mine → dock
  → reward, so authors copy a known-good shape.
- **Editor later, not now.** A visual node editor is a nice-to-have
  that consumes the same JSON schema; the schema (§2.1, §3.3) is the
  contract it must emit. Do not build the editor before the schema
  has survived two content packs.
- **RON considered and rejected for content.** JSON is already a
  workspace dependency with `serde_json`; RON would add a dependency
  for marginal authoring ergonomics. ADR-0007 rejected RON for
  *saves* on float round-trip grounds — content has no such
  requirement, but consistency and zero new dependencies win. If an
  author tooling pass later demands RON, add a converter, not a
  second loader.

---

## 8. Save/load

Quest state is a single ADR-0007 `SnapshotSection`:

```
section "quests", version 1:
  quest_instances: { quest_id: { state, stage_index, objective_progress,
                                 scanned_body_ids, started_at, completed_at } }
  reputation:      { faction_id: i32 }
  npc_affinity:    { npc_id: i32 }
  variables:       { flag_name: bool, var_name: i64 }   // one typed map each
  content_spec_version: u32   // must match loaded pack; mismatch = error
```

- Saved **only at a substep boundary**, with the physics world
  (ADR-0007 §2) — after the quest manager has drained messages for
  the frame, so no event is half-applied.
- **Active dialogue sessions are not saved.** On load, any open
  session is closed as `interrupted` and the player re-hails. This
  avoids serialising UI/transient state and is the only sane policy
  until dialogue is a deterministic simulation (it is not, and
  should not be — §6 lip-sync is presentation).
- Definition files are **not** saved; on load the pack is reloaded
  from disk and `content_spec_version` is checked (like ADR-0007's
  seed/spec check). Unknown quest ids in a save (pack changed) are a
  typed load error, not silently dropped.
- No bitwise determinism claim for quest state (unlike physics):
  round-trip equality of the section payload is the acceptance test.
  Quest state is gameplay, not the n-body simulation.

---

## 9. Worked example: "First Survey of Veyra"

```jsonc
// content/quests/first_survey.json
{
  "schema_version": 1, "id": "first_survey",
  "title": "First Survey of Veyra", "giver": "station.veyra_dock",
  "offer": { "dialogue": "veyra_dock.intro", "entry": "offer" },
  "stages": [
    { "id": "scan", "objectives": [
        { "id": "scan_veyra", "type": "scan", "target": "planet:veyra", "count": 1 } ] },
    { "id": "sample", "objectives": [
        { "id": "mine_iron", "type": "mine", "resource": "iron_ore", "count": 10 } ] },
    { "id": "deliver", "objectives": [
        { "id": "dock_back", "type": "dock", "target": "station:veyra_dock" },
        { "id": "hand_over", "type": "deliver", "item": "iron_ore",
          "count": 10, "consume": true } ] }
  ],
  "rewards": [ { "credits": 500 },
               { "reputation": { "veyra_authority": 10 } } ]
}
```

```jsonc
// content/dialogue/veyra_dock.json (excerpt)
{ "schema_version": 1, "id": "veyra_dock.intro",
  "nodes": {
    "greeting": { "kind": "line", "speaker": "npc.mara",
      "text": "dialogue.mara.greeting", "audio": "voice.mara.greeting",
      "next": "offer" },
    "offer": { "kind": "line", "speaker": "npc.mara",
      "text": "dialogue.mara.offer_survey",
      "on_enter": [ { "quest": "first_survey", "do": "offer" } ],
      "next": "choice" },
    "choice": { "kind": "choice", "choices": [
        { "text": "dialogue.choice.accept", "to": "accept",
          "effects": [ { "quest": "first_survey", "do": "accept" } ] },
        { "text": "dialogue.choice.decline", "to": "decline" } ] },
    "accept":  { "kind": "line", "speaker": "npc.mara",
      "text": "dialogue.mara.accepted", "next": "bye" },
    "decline": { "kind": "line", "speaker": "npc.mara",
      "text": "dialogue.mara.declined", "next": "bye" },
    "bye": { "kind": "end" }
  } }
```

Accepting starts stage 0; scanning Veyra (future scanner system) fires
`ScanCompleted`, the manager advances the stage; mining fills the
counter; docking + delivering completes the quest and applies the
rewards through the same effect path as dialogue. No quest-specific
code exists anywhere.

---

## 10. Lip-sync and animation hooks (deferred, but not painted into a corner)

Voice, visemes, and rigged animation are **explicitly out of scope**
(requirements list them separately; PLAN-v0.2 defers animation work).
The hooks, however, must be designed now or dialogue will be rewritten
to add them:

- **Data carries opaque keys only.** A `line` node may carry `audio`,
  `viseme_track`, `animation`, and `portrait` (§2.1). These are
  strings resolved by a future presentation layer; the quest core
  never loads audio, never knows a viseme, and never assumes a rig
  exists. A line with no `audio`/`animation` is fully valid.
- **The runtime emits one message per line** (`DialogueLine`, §4.2)
  carrying the same keys plus the resolved speaker target. A future
  `LipSyncPlugin` / animation plugin consumes it, plays audio, and
  drives visemes/blends from the audio's timing metadata. If no such
  plugin is present, the line renders as text and advances — identical
  logic, no fallback code path.
- **Lip-sync never gates progression.** Advancement is by player
  intent or `auto_advance_ms` (a plain duration, not "when the mouth
  closes"). Viseme timing is derived at runtime from the audio asset,
  never baked into content, so a re-recorded line needs no content
  edit. This is the standard separation: phoneme/viseme data is
  audio-derived metadata, not dialogue structure.
- **Animation is an effect, not a node kind.** `play_animation`
  (§2.4) is presentation-only: the manager forwards it, the
  presentation layer maps `clip` → animation asset and blends it
  (requirements: animation blending is a separate system). A speaker
  with no rig ignores it. Dialogue logic never waits on animation
  completion.
- **What would paint us into a corner (and is forbidden):** embedding
  phoneme timelines in JSON, requiring an `Entity` with a rig at
  dialogue-open time, advancing lines on audio-finished callbacks, or
  keying dialogue logic on the speaker's animation state. All four
  are excluded by the message + opaque-key design above.

---

## 11. Phasing (suggested, after v0.2 docking lands)

1. **Core + one vertical slice.** Pure quest/dialogue core, validator,
   `"quests"` snapshot section, hailing against the v0.2 station, and
   the §9 quest reduced to hail → dialogue → dock. Proves the bus,
   state machine, and save path before scan/mine/combat exist.
2. **Scanning and mining objectives.** Add the two producer systems
   (their own research briefs); quest side is two message types.
3. **Combat objectives.** `kill`/`damage`/`protect` once ship combat
   exists; `hostile` dialogue endings wired to engage requests.
4. **Voice/lip-sync/animation presentation plugins.** Consume
   `DialogueLine`; zero quest-core changes expected.
5. **Co-op.** Quest instances become per-player; `ReputationChanged`
   and `QuestChanged` become server-authoritative events (see
   `docs/research/networking.md`). Dialogue sessions stay local.

## 12. Acceptance tests (headless, `stellar-engine`)

- State machine: every legal edge in §3.2 transitions; every illegal
  edge (including `active -> offered`, accept-on-complete) is a no-op.
- Conditions: full predicate table, including `quest_stage >=`,
  band boundaries at exactly `-40/-10/10/40`, `docked_with`.
- Effects: order preservation, reputation clamp at ±100, propagation
  depth-1 only (A→B does not move C), illegal `quest` effects no-op.
- Objectives: `scan` dedupes repeat scans of one body; `mine` counts
  amounts; `kill` ignores non-player attackers; duplicate `seq`
  events do not double-count; `deliver` consumes cargo only when
  `consume: true`.
- Dialogue: choice filtering (hidden vs. disabled), branch fallback,
  guarded `line` skip, `on_enter`/`on_exit` order, cancel runs
  `on_exit` unless suppressed.
- Validation: each §7 check rejects a crafted bad pack with a
  file/field-naming error; the §9 example pack passes.
- Save: `"quests"` section round-trips exactly; active session is
  discarded on load; `content_spec_version` mismatch is a typed
  error.

## 13. Sources

Project sources are cited inline above. External references consulted:

- Hagenlocher, *Data-aware Dialogues for Video Games* (2025) —
  dialogue as `f: Label, Vars -> Label, Vars` with flat typed
  variables; supports the structured condition/effect model in §2.4.
  <https://philipphagenlocher.de/post/data-aware-dialogues-for-video-games/>
- Ryan, *A Lightweight Videogame Dialogue Manager* (2016) —
  data-defined dialogue graphs with explicit coherence guarantees
  enforced at authoring time; supports §7 validation-first design.
  <https://jamesryan.computer/papers/2016_ryan_a_lightweight_videogame_dialogue_manager.pdf>
- Parlance pattern cookbook, *Quest as a state machine* — ordered
  stages, `advance` from effects, `quest` conditions reading stage
  order (`>=` = at or past). Supports §3.1–§3.3.
  <https://orbitope.com/parlance-releases/docs/cookbook/>
- *Quest States and Dependencies* (Crafting Play) — offered/accepted/
  in-progress/resolved transitions with flags set by actions.
  Supports §3.2's decline-stays-offered rule.
  <https://crafting-play.vercel.app/game-design/narrative-and-quest-design/quest-states-and-dependencies/>
- *Reputation & Factions* (Game Mechanic Compendium) and
  *Designing Reputation & Faction Systems Players Feel* (Sinfull
  Studios) — hidden scalar behind labelled tiers, thresholds gating
  content, faction–faction propagation via a weighted graph.
  Supports §5 (propagation truncated to depth 1).
  <https://compendium.tallmove.com/mechanics/reputation-factions>,
  <https://sinfullstudios.com/reputation-faction-systems-design/>
- Bevy 0.20.1: `Event` → `Message` rename (see
  `docs/research/gamepad.md` §2.4); message-based cross-system
  communication as used throughout §4.
