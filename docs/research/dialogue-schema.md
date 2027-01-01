# Research brief: Dialogue tree schema (JSON)

Status: decision-grade recommendation, pre-implementation. No engine code.
Audience: implementer of the quest/dialogue plugin (engine) and the first
dialogue content pack (demo/game). Subordinate to the frozen contracts in
ADR-0001 (crate split), ADR-0006 (contacts/attachments/docking), and
ADR-0007 (versioned snapshot sections), and to `docs/research/quests.md`
(§2 dialogue model, §3 quest state machine, §4 event bus, §8 save) and
`docs/research/factions.md` (reputation bands, hailing). Where those
documents disagree with this one, they win and the disagreement is
flagged. This brief makes the dialogue JSON **concrete**: exact node
shapes, the closed condition/effect enums, speaker binding, validation,
determinism, and the load/cache path. `quests.md` §9 gives one excerpt;
§8 below gives a complete, loadable example.

Inputs read: `docs/research/quests.md`, `docs/research/factions.md`
(§1–§2 bands, §6 hailing), `docs/research/determinism.md` (§2 ordered
iteration, §3 hash-map trap, §6 seeded RNG), ADR-0006, ADR-0007,
`requirements.md` (dialogue trees, hailing ships and stations).

Current state (verified, not assumed): **none of this exists.** There is
no dialogue, quest, faction, or hailing code in any crate. This brief
specifies the content contract only; the engine types are a mechanical
transliteration of it.

---

## 0. Recommendation in one paragraph

Dialogue trees are **JSON graphs**, loaded once, validated before the
game starts, and cached as immutable definitions. A tree is a map of
nodes discriminated by `kind` — `line`, `choice`, `branch`, `effect`,
`end` — connected by node-id strings. Conditions and effects are
**closed, structured enums** (no expression language, no RNG, no
code); every reference is a stable string id (`npc.mara`,
`station.veyra_dock`, `quest.<id>`, `flag.<name>`), never an `Entity`
or `BodyId`. Speakers bind by id at hail time: content names the NPC
or station; the runtime resolves it against the live `Hailable`
binding. A session is transient (not saved): it holds only a
`tree_id`, a current node id, and a history list. If a pack fails
validation, loading fails with a file/field-naming error — invalid
dialogue never runs.

---

## 1. File layout and top-level shape

```
content/dialogue/*.json     one tree per file (see §8); grouped by actor
content/npcs.json           NPC definitions (§5)
content/factions.json       factions and reputation bands (factions.md §2)
content/quests/*.json       quest definitions (quests.md §3.3)
strings/*.json              localisation key -> text (quests.md §7)
```

```jsonc
{
  "schema_version": 1,                  // required; loader rejects other values
  "id": "veyra_dock.haul_offer",        // required; unique across all packs
  "title": "Veyra Dock — Hauling Offer",// optional, authoring/UI only
  "entry": "greet",                     // required; node id to start at
  "nodes": { /* node-id -> node, §2 */ }
}
```

Rules:

- `id` and `entry` are required. `entry` must name a node in `nodes`.
- Node ids are arbitrary strings, unique by construction (JSON object
  keys). The loader must reject duplicate keys in a file rather than
  let a later definition silently overwrite an earlier one (a plain
  `serde_json` map deserialisation does the latter — see §6).
- `schema_version` is a pack-level integer, checked against the
  loader's supported version and recorded as `content_spec_version`
  in the `"quests"` snapshot section (ADR-0007, quests.md §8).
- Files are discovered in sorted filename order (§7) so load order —
  and therefore any duplicate-id error — is deterministic.

## 2. Node types

Every node carries the **common fields** below, plus the fields of
exactly one kind. A node with a missing or unknown `kind`, or with
kind-specific fields belonging to another kind, is a validation
error.

### 2.1 Common fields

| Field | Type | Meaning |
|---|---|---|
| `kind` | string | `line` \| `choice` \| `branch` \| `effect` \| `end` |
| `if` | condition (§3) | Optional guard on entering the node. A guarded `line`/`effect` whose condition fails is skipped: the runner follows the node's `fallback` (if present) else its `next`, and never displays/runs it. |
| `on_enter` | effect[] (§4) | Applied atomically, in listed order, when the node is entered. |
| `on_exit` | effect[] (§4) | Applied when the node is left, including on cancel (unless `no_exit_on_cancel`). |
| `fallback` | node id | Where a failed `if` guard goes. If absent and the guard fails, a `line`/`effect` advances via `next`; a `branch` ends the dialogue. |
| `no_exit_on_cancel` | bool | Default `false`. Suppresses `on_exit` when the player cancels the session on this node. |

### 2.2 `line`

```jsonc
{ "kind": "line", "speaker": "npc.mara",
  "text": "dialogue.mara.haul_greeting",   // localisation key, never inline text
  "audio": "voice.mara.haul_greeting",     // optional, opaque asset key
  "viseme_track": "viseme.mara.haul_greeting", // optional, presentation only
  "animation": "mara.gesture_offer",       // optional, presentation only
  "portrait": "portrait.mara",             // optional; default from NPC def (§5)
  "auto_advance_ms": 0,                    // optional; 0/absent = wait for input
  "next": "gate" }                         // required
```

Advances on player input (`DialogueIntent::Advance`) or after
`auto_advance_ms` if set. Presentation fields are opaque keys resolved
by a future presentation layer; a line with none of them is fully
valid and the dialogue logic is identical (quests.md §10). The runner
emits one `DialogueLine` message per displayed line, carrying the
resolved speaker, so lip-sync/animation consume it without the quest
core knowing anything about rigs or audio.

### 2.3 `choice`

```jsonc
{ "kind": "choice",
  "choices": [
    { "id": "take_job",                          // required, unique in this node
      "text": "dialogue.choice.take_haul_job",   // localisation key
      "to": "offer",                             // required; target node id
      "if": { "faction_band": "veyra_authority", "in": ["neutral","trusted","ally"] },
      "style": "disabled",                       // optional: normal | disabled | hidden
      "disabled_reason": "dialogue.choice.requires_standing", // optional key
      "effects": [ /* applied on selection, before entering `to` */ ] },
    { "id": "decline", "text": "dialogue.choice.decline", "to": "decline_line" }
  ],
  "fallback": "bye" }                            // optional; see validation §6
```

- `hidden`: the choice is not rendered when its `if` fails.
- `disabled`: rendered but greyed, with the optional
  `disabled_reason` key. Use for "show what you're locked out of";
  use `hidden` for secrets. A disabled choice is not selectable and
  its effects never fire.
- A choice with no `if` is always visible.
- Selecting a choice runs the choice's `effects`, then enters `to`.

### 2.4 `branch`

```jsonc
{ "kind": "branch",
  "arms": [
    { "if": { "faction_band": "veyra_authority", "in": ["hostile"] }, "to": "refusal" },
    { "if": { "quest": "haul_ore_vexa", "state": "active" },          "to": "already" },
    { "if": { "docked_with": "station.veyra_dock" },                  "to": "docked_menu" }
  ],
  "fallback": "remote_hail" }   // required (§6): first non-matching arm set
```

Silent conditional fork: arms are evaluated in listed order and the
first passing arm wins. No passing arm goes to `fallback`. A `branch`
has no UI and no `next`. Evaluation order is part of the content's
meaning — most-specific conditions first (hostile before active
before docked) — which is why arm order is preserved and never
sorted at load.

### 2.5 `effect`

```jsonc
{ "kind": "effect",
  "id": "offer_haul",                 // unique within the tree (§6)
  "effects": [ { "quest": "haul_ore_vexa", "do": "offer" } ],  // required, non-empty
  "next": "offer_choice" }            // required
```

Runs `effects[]` in order, then moves to `next`. No UI. Used for
quest offer/accept, rewards, and flag sets mid-conversation. An
`effect` node may itself carry `on_enter`/`on_exit`; its own
`effects` run between them, in the order: `on_enter` → `effects` →
`next`. (Authors should prefer `effects` over `on_enter` here so the
intent is visible at the node.)

### 2.6 `end`

```jsonc
{ "kind": "end", "end_id": "accepted" }   // end_id: required, free string
```

Closes the session, firing `DialogueEnded { tree, end_id }`. `end_id`
distinguishes endings (`accepted` / `declined` / `hostile` /
`refused` / `in_progress`); quest `talk` objectives match on it
(quests.md §3.4). An `end` has no `next`, no `choices`, no `arms`.

### 2.7 Flow summary

Linear flow uses `next`; branching uses `choices`/`arms`. Cycles are
legal (return-to-menu, re-ask) — the validator warns on unreachable
nodes and on cycles with no exit to an `end`, not on cycles
themselves (quests.md §2.1). Interruption (cancel, target destroyed,
undock during a docked dialogue) closes the session with
`interrupted = true`; effects already applied stay applied — dialogue
is a conversation, not a transaction (quests.md §2.3).

## 3. Conditions (closed enum)

A condition is a JSON object with exactly one discriminant key. Leaf
predicates test the live world state; combinators compose them.
Comparison operators for numeric leaves are `eq` / `ne` / `lt` /
`lte` / `gte` / `gt` — exactly one per leaf, value an integer
(`i64`) except `within_m` (§3.5). Unknown discriminant, missing
operator, or a float where an integer is required is a validation
error, not a runtime `false`.

```jsonc
// Combinators
{ "all": [ <cond>, ... ] }    // AND; empty list = true
{ "any": [ <cond>, ... ] }    // OR;  empty list = false
{ "not": <cond> }

// Flags and numeric variables (VariableStore, quests.md §8)
{ "flag": "haul.intro_seen", "is": true }              // bool flag
{ "var": "haul.conversations", "gte": 2 }              // i64 variable

// Quest state / stage (quests.md §3)
{ "quest": "haul_ore_vexa", "state": "active" }        // unavailable|offered|active|complete|failed
{ "quest_stage": "haul_ore_vexa", "gte": 1 }           // stage index; -1 = not started
{ "has_quest": "haul_ore_vexa" }                       // offered or active

// Reputation (factions.md §2: scalar in [-100,100], bands derived)
{ "reputation": "veyra_authority", "gte": 20 }         // raw scalar compare
{ "faction_band": "veyra_authority", "in": ["trusted","ally"] }  // band membership

// NPC affinity (quests.md §5.1: separate from faction reputation)
{ "npc_affinity": "npc.mara", "gte": 10 }

// Inventory
{ "has_item": "iron_ore", "count": 3 }

// Docking (ADR-0006 attachment state, never a Transform)
{ "docked": true }                                     // docked anywhere
{ "docked_with": "station.veyra_dock" }                // docked to this hailable id

// f64 proximity (PhysicsWorld, metres; §3.5)
{ "near": "station.veyra_dock", "within_m": 50000 }

// Scan stage (§3.6)
{ "scan_stage": "planet:veyra", "gte": 2 }             // 0..3, see §3.6
```

### 3.1 Flags

Flags are named booleans in the variable store (`haul.intro_seen`).
Content sets them only via the `set_flag` effect (§4.1); nothing else
mutates them. A flag that is never set reads as `false`.

### 3.2 Quest stage

`quest_stage` reads the quest instance's current `stage_index`
(`-1` when not started, quests.md §3.3). `gte` is the idiomatic use
("at or past stage n") because stages advance monotonically within a
run; `eq` is allowed but discouraged — a stage the player has passed
no longer equals it. `state` is exact-match against the state
machine; there is no "active or later".

### 3.3 Reputation band

Bands are **derived from the integer scalar at read time**, never
stored (factions.md §2). `faction_band` checks membership in a
contiguous range from `content/factions.json`; the validator
requires each faction's bands to cover `[-100, 100]` exactly, with
no gaps or overlaps. `reputation` compares the raw scalar for
thresholds bands don't express. Both read through the single faction
manager; dialogue never touches the scalar directly.

### 3.4 Docking state

`docked` / `docked_with` are answered by the ADR-0006 attachment
layer, not by inspecting positions or `Transform`s. `docked_with`
takes a stable hailable id (`station.veyra_dock`), resolved against
the spawn binding at runtime — content never names a `BodyId`.
Undocking flips the condition immediately on the `Undocked` message.

### 3.5 f64 proximity (`near`)

`within_m` is a **distance in metres, compared in `f64` physics
space** between the player ship's barycentric position and the
target's, read through `PhysicsWorld` (quests.md §4.2, §6.1). It is
the one place dialogue data carries a float, and it is a threshold,
not a stored state: the condition is re-evaluated at node entry,
never cached in the session. It must be finite and `> 0` (validator
rejects `0`, negatives, `NaN`/`Infinity` — JSON cannot spell the
latter two, so a string in this field is also an error). Proximity
is a *read*: dialogue may use it to route a hail (`docked_menu` vs.
`remote_hail`), never to move anything. Hail *availability* itself
is gated by the same f64 check in the hailing system (§5.3); `near`
in a dialogue is a second, content-level gate, not a replacement.

### 3.6 Scan stage

`scan_stage` reports how thoroughly a scan target has been surveyed,
as an integer ladder, mirroring `quest_stage` so the same operators
apply:

| Value | Meaning |
|---|---|
| `0` | Not scanned |
| `1` | Coarse scan (kind/presence known) |
| `2` | Detailed scan (composition/resources known) |
| `3` | Complete survey (full data) |

The target is a scan tag (`planet:veyra`), not a `BodyId`, resolved
by the scanning system (quests.md §3.4 `scan` objective). The value
is read from the scan store at condition-evaluation time; dialogue
never sets it — only `ScanCompleted` messages advance it. Unknown
scan tags are a validation error, as are values outside `0..=3` in
any constant use.

## 4. Effects (closed enum)

Effects are a list, applied **in listed order** on node entry,
node exit, or choice selection, by the quest manager only
(quests.md §4.3 — one writer). Each effect is a JSON object with
exactly one discriminant key. An illegal effect (e.g. `accept` on a
`complete` quest) is a **no-op with a debug warning**, never a
panic: content bugs must not crash the game.

```jsonc
// Flags and variables (§4.1)
{ "set_flag": "haul.intro_seen", "value": true }
{ "set_var": "haul.conversations", "value": 1 }        // i64
{ "add_var": "haul.conversations", "delta": 1 }        // i64

// Reputation and affinity (§4.2; clamped by the faction manager)
{ "reputation": "veyra_authority", "delta": 5 }        // i32, clamped [-100,100]
{ "npc_affinity": "npc.mara", "delta": 3 }

// Quests (§4.3; state machine, quests.md §3.2)
{ "quest": "haul_ore_vexa", "do": "offer" }            // offer|accept|decline|complete|fail|abandon|reset|start
{ "quest_stage": "haul_ore_vexa", "advance": true }

// Items and credits (§4.4)
{ "give_item": { "item": "scanner_mk2", "count": 1 } }
{ "grant": { "item": "iron_ore", "count": 10 } }
{ "grant": { "credits": 500 } }

// Presentation-only (§4.5) and escape hatch (§4.6)
{ "play_animation": { "speaker": "self", "clip": "nod" } }
{ "spawn_message": "custom", "payload": { ... } }
```

### 4.1 Set flag / variables

`set_flag` writes a named bool; `set_var`/`add_var` write or
increment a named `i64` variable. Values are integers only — a
float in an effect is a validation error (quests.md §2.4: floats
in dialogue data imply tuning the engine cannot validate). Variable
names are namespaced by convention (`haul.conversations`).

### 4.2 Change reputation

`reputation` routes through the faction manager, which clamps to
`[-100, 100]` and applies depth-1 propagation through the
`relations` matrix (factions.md §3) — dialogue never writes the
scalar. `npc_affinity` is a separate per-NPC integer, never
auto-coupled to faction reputation; authors write both effects
explicitly when they want coupling (quests.md §5.1, §5.4).

### 4.3 Start quest

`quest` effects drive only the legal edges of quests.md §3.2:
`offer` (`unavailable → offered`, guarded by prerequisites),
`accept` (`offered → active`), `decline` (stays `offered`),
`complete` / `fail` (`active → …`), `abandon`, and `reset`
(repeatable quests only). **`start` is sugar for an atomic
offer-then-accept**: if the quest is `unavailable` and its
prerequisites pass it goes straight to `active`; if it is already
`offered` it is accepted; otherwise it is a no-op with a warning.
`start` exists for one-shot offers where a separate offer step
would be ceremony; the worked example (§8) uses the explicit
`offer` + `accept` pair so the player can decline. `quest_stage`
with `advance: true` moves an active quest to its next stage only
if all current-stage objectives are satisfied; otherwise no-op.

### 4.4 Give item

`give_item` adds `count` of `item` to the player's inventory and
`grant` adds credits or an item through the economy/inventory path
— the two forms are kept because quests.md §2.4/§9 uses both
(`grant` for rewards, `give_item` for mid-dialogue handouts such as
a scanner). Item ids must exist in the item registry (validation,
§6). `count` must be a positive integer.

### 4.5 Presentation-only

`play_animation` is forwarded to the presentation layer and never
gates progression (quests.md §10). `speaker` is `self` (the current
speaker target) or an explicit NPC id.

### 4.6 Escape hatch

`spawn_message` forwards a named, game-defined message to the bus.
It is the only way dialogue can request things outside this schema
(e.g. a `CombatEngage` request on a `hostile` ending). It must be
declared by the receiving system; an undeclared message name is a
validation warning (the dialogue loader cannot know every game's
systems, but the validator reports it when a registry of known
names is available). Effects never call functions, name Rust types,
or carry `Entity`/`BodyId`s.

### 4.7 Effect `id`

An effect entry may carry an `id` (e.g.
`{ "id": "haul.accept_rep", "reputation": "veyra_authority", "delta": 2 }`).
When present, ids must be unique within the tree (§6). Ids exist
for debugging traces and for detecting accidental double-application
when a node is revisited in one session; they do not make effects
idempotent by themselves. `effect` nodes (§2.5) always carry a
required `id` for the same reason.

## 5. Speaker / NPC binding

Content names speakers; the runtime binds them. A `line`'s
`speaker` is one of:

| Value | Resolves to |
|---|---|
| `"player"` | The player character (built-in, no NPC def) |
| `"narrator"` | Off-screen narration (built-in) |
| `"npc.<id>"` | An entry in `content/npcs.json` (§5.1) |
| `"station.<id>"` / any hailable id | The hailable the dialogue was opened on (the session's `speaker_target`) |
| `"self"` | Alias for the session's `speaker_target` (used in `play_animation`) |

```jsonc
// content/npcs.json entry
{ "id": "npc.mara", "name": "Mara Voss", "faction": "veyra_authority",
  "role": "quartermaster", "default_affinity": 0,
  "dialogue": { "default": "veyra_dock.haul_offer", "docked": "veyra_dock.haul_offer" },
  "voice": "voice.mara", "portrait": "portrait.mara" }
```

Binding rules:

1. **Resolution order.** A `line` with an explicit `npc.<id>`
   speaker uses that NPC's def for display name, faction, and
   default `portrait`/`voice`. A `station.<id>` (or `self`) speaker
   uses the session's `speaker_target` — the `Hailable` binding
   resolved from the hail request (quests.md §6.1). Node-level
   `portrait`/`audio`/`animation` override the def defaults; they
   never replace the speaker identity.
2. **Content never stores runtime identity.** The `BodyId` of the
   station and the `Entity` of the NPC are resolved at hail time by
   the game-side spawn binding (`BodyId → hailable_id`); the tree
   only ever sees `station.veyra_dock` and `npc.mara`. The same
   tree therefore works against any station spawned with that id.
3. **Entry selection.** The `Hailable` binding names which tree to
   open (`dialogue.default` / `dialogue.docked` on the NPC def, or
   the hailable's own entry). The tree's `entry` node is then chosen
   by the `if` guards and `branch` arms inside the tree (§2.4) —
   docked vs. remote, quest state, reputation band (factions.md
   §6.3: a `hostile` band routes to an authored refusal branch, not
   a code branch). Hailing is an entry point into a tree, not a
   separate system.
4. **Unknown speaker = load error.** A `speaker` that is not
   `player`/`narrator`/`self` and matches no NPC def and no hailable
   id in the pack fails validation. A speaker that is valid in the
   pack but whose body is not present when the dialogue opens is a
   runtime condition: the session opens against whatever the hail
   bound, and `self` speakers use that binding — never a panic.

## 6. Validation rules

Validation runs headless, before any game code runs
(`stellar-demo --validate-content`, CI-friendly), over the whole
pack: every dialogue file plus the quests, factions, NPCs, and
strings it references. Loading invalid content is a **typed error
naming the file and field** — never a silent skip, never a
deferred runtime surprise (quests.md §7).

### 6.1 Errors (block loading)

**Structure**

- Duplicate JSON keys in any file; duplicate tree `id`s across the
  pack; duplicate node ids within a tree; duplicate `id`s within a
  node's `choices`; duplicate effect `id`s within a tree (§4.7).
  (The parser must detect duplicate keys — a default map
  deserialiser silently keeps the last value.)
- Unknown `kind`; kind-specific fields present on the wrong kind;
  missing required fields (`line.text`/`line.next`, `choice.choices`,
  `branch.arms`/`branch.fallback`, `effect.effects`/`effect.next`,
  `end.end_id`).
- `schema_version` not supported; non-integer where an integer is
  required; `within_m` non-finite or `≤ 0`; `auto_advance_ms` `< 0`;
  `give_item`/`grant` `count` not a positive integer.
- Unknown condition or effect discriminant; condition leaf missing
  its comparison operator; `quest.do` value outside the §4.3 set.

**Reference integrity (dangling references)**

- `entry`, `next`, `fallback`, `choices[].to`, `arms[].to` naming a
  node that does not exist in the tree.
- Conditions/effects naming an unknown quest, faction, NPC, item,
  scan tag, or hailable id.
- `speaker` (§5), `text`/`disabled_reason` localisation keys absent
  from the strings table (when strings are loaded with the pack),
  `portrait`/`audio`/`animation` asset keys absent from the asset
  registry (warning if no registry is available — §6.3).
- `faction_band` naming a band id the faction does not define;
  `quest.do`/`quest_stage` on a quest with no stages (for
  `quest_stage`).

**Graph shape — no dead ends**

- **Every non-`end` node has an outgoing edge**: `line` and
  `effect` need `next`; `choice` needs a non-empty `choices` list;
  `branch` needs `arms` and a `fallback`. A node that can only ever
  be entered and never left is an error.
- **Every choice has an exit**: each `choices[]` entry must carry a
  resolvable `to`; the node must have at least one unguarded choice
  (no `if`), or a `fallback` — otherwise a failed condition could
  leave the player facing an empty menu with no way out.
- **Every `branch` has an exit**: `fallback` is required (unlike
  quests.md §2.1's optional form — a silent end mid-hail is a dead
  end, so this schema makes it mandatory). Every arm needs `if`
  and `to`.
- **No unreachable nodes**: every node must be reachable from
  `entry` by following `next`/`to`/`arms`/`fallback` edges. (A
  node reachable only via a guarded edge still counts as
  reachable — guards are runtime state.)
- **No dead cycles**: a strongly-connected component of nodes with
  no edge leaving it and no `end` inside is an error. Cycles with
  an exit (return-to-menu) are legal.
- **Effect ids unique**: see §4.7 / Structure above.

**Determinism**

- No RNG constructs anywhere: there is no `random`/`chance`/`pick`
  variant, so any such key is an unknown-discriminant error. No
  unknown keys on nodes, conditions, or effects at all — a stray
  key is almost always a typo (`"nex"` for `"next"`) that would
  otherwise fail silently. (This is a closed-schema rule; new
  fields arrive as schema changes with tests.)

### 6.2 Warnings (load, but report)

- A `line` with `audio` but no `auto_advance_ms` is fine (input
  advances) — no warning. A `choice` whose every choice is
  `hidden`-guarded except one unguarded choice is legal but
  reported if the unguarded choice is also `disabled`-guarded.
- A `quest` effect that is a legal transition only from a state
  the tree's own guards exclude (e.g. `accept` on a node only
  reachable when the quest is `complete`) — reported, since it is
  almost always a content bug, though not a structural error.
- A tree whose `end` nodes all share one `end_id` (no ending
  distinction for `talk` objectives).
- Presentation-only fields on a `branch`/`effect` node (harmless,
  ignored).

### 6.3 What the validator does not do

It does not evaluate conditions, simulate playthroughs, or check
that a quest's objectives are achievable — those are runtime and
playtest concerns. It does not require `strings`/asset registries
when they are not loaded; it degrades to warnings for those checks
only. Quest-definition checks (prerequisite cycles, band coverage,
`|propagation| ≤ 1`) belong to the quests/factions validators
(quests.md §7, factions.md §7); the dialogue validator consumes
their results for cross-reference checks.

## 7. Runtime: load, cache, run

### 7.1 Load once, validate, then cache

1. **Discover** `content/dialogue/*.json` in sorted filename order.
2. **Parse** each file into a `DialogueTree` value, rejecting
   duplicate keys during parsing.
3. **Validate** the whole pack in two phases: per-file structure
   and graph shape first (§6.1), then cross-file references once
   all quests/factions/NPCs/strings are known. Two phases are
   required because a tree may reference a quest defined in a file
   loaded after it.
4. **Intern** the validated trees into a `DialogueRegistry`:
   `tree_id → Arc<DialogueTree>`, keyed in a `BTreeMap` (sorted,
   deterministic iteration; no `HashMap` iteration anywhere in
   loading or evaluation — determinism.md §3). Definitions are
   immutable after this point; there is no mutating API.

The registry is the cache. There is no per-hail parsing, no file
I/O on the dialogue hot path, and no per-node allocation: a
session holds only `tree_id`, `current_node: NodeId`, and
`history: Vec<NodeId>` (quests.md §2.3), all resolved against the
cached `Arc`. Opening a dialogue is a manager call
`open(tree_id, entry_node, target)`; advancing runs the current
node's `on_exit`, evaluates the next node's `if` guard, then runs
`on_enter` — effects applied atomically, in order, through the
quest manager (one writer, quests.md §4.3).

### 7.2 Reload (development only)

In development, a content watcher may rebuild the registry on file
change: the new pack is parsed and validated fully, then the
registry `Arc` is swapped atomically. Sessions already open keep
the old `Arc` alive and finish on the old tree — a reload never
mutates a live session. In production builds there is no watcher
and no reload path; the registry is built once at startup and the
game errors out on invalid content rather than running degraded.
Hot reload is a dev convenience, never a determinism input: it
cannot fire mid-frame, and saved state records only
`content_spec_version`, not which reload produced it.

### 7.3 Determinism

Dialogue is deterministic by construction, not by discipline:

- **No RNG.** There is no random variant in the condition or
  effect enums (§6.1 rejects them). Any variation in what a player
  sees comes from recorded state — flags, quest stage, reputation
  band, docking, proximity, scan stage — all of which are
  functions of the sim event history.
- **Ordered evaluation.** `all`/`any` short-circuit in listed
  order; `branch` arms take the first match; effects apply in
  listed order; nodes are entered via `entry` only. Nothing is
  iterated over a hash map.
- **Integer state.** Variables are `i64`, reputation `i32`;
  clamping and band derivation are exact integer operations. The
  only float is `within_m`, a threshold compared against an `f64`
  distance read from `PhysicsWorld` at evaluation time — dialogue
  stores no float state.
- **No wall clock, no frame counts.** `auto_advance_ms` is a
  presentation timer; it decides *when* a line advances, never
  *what* happens. Conditions read sim state, never `Time`.
- **Sessions are not saved** (quests.md §8): on load, any open
  session is discarded as `interrupted` and the player re-hails.
  Dialogue state that matters (flags, quest state, reputation)
  lives in the `"quests"` snapshot section, so re-hailing
  reproduces the correct branch without serialising the session.

### 7.4 What the runtime never does

- It never parses JSON, reads files, or consults the filesystem
  after startup.
- It never calls a function, names a Rust type, or touches an
  `Entity`/`BodyId` — only string ids and the messages on the
  quests.md §4.2 bus (`DialogueOpened`/`DialogueLine`/
  `DialogueEnded`).
- It never writes quest, variable, or reputation state directly;
  effects are requests to the quest manager.

## 8. Worked example: hailing a station, accepting a hauling job

A quartermaster offers a cargo run. The player hails Veyra Dock
from range (remote hail routes to a "dock first" ending), docks,
takes the job, and accepts. The quest itself is defined in
`content/quests/haul_ore_vexa.json` (excerpt); the dialogue is one
complete file.

```jsonc
// content/quests/haul_ore_vexa.json (excerpt)
{
  "schema_version": 1, "id": "haul_ore_vexa",
  "title": "Haul Ore to Vexa Port", "giver": "station.veyra_dock",
  "offer": { "dialogue": "veyra_dock.haul_offer", "entry": "greet" },
  "prerequisites": [ { "flag": "survey.intro_seen", "is": true } ],
  "stages": [
    { "id": "load", "objectives": [
        { "id": "take_cargo", "type": "flag", "flag": "haul.cargo_loaded" } ] },
    { "id": "deliver", "objectives": [
        { "id": "dock_vexa", "type": "dock", "target": "station:vexa_port" },
        { "id": "hand_over", "type": "deliver", "item": "iron_ore",
          "count": 10, "consume": true } ] }
  ],
  "rewards": [ { "credits": 1200 },
               { "reputation": { "veyra_authority": 8 } } ]
}
```

```jsonc
// content/dialogue/veyra_dock.haul_offer.json
{
  "schema_version": 1,
  "id": "veyra_dock.haul_offer",
  "title": "Veyra Dock — Hauling Offer",
  "entry": "greet",
  "nodes": {
    "greet": {
      "kind": "line", "speaker": "npc.mara",
      "text": "dialogue.mara.haul_greeting",
      "audio": "voice.mara.haul_greeting",
      "next": "gate"
    },

    "gate": {
      "kind": "branch",
      "arms": [
        { "if": { "faction_band": "veyra_authority", "in": ["hostile"] },
          "to": "refusal" },
        { "if": { "quest": "haul_ore_vexa", "state": "active" },
          "to": "already" },
        { "if": { "quest_stage": "haul_ore_vexa", "gte": 1 },
          "to": "already" },
        { "if": { "docked_with": "station.veyra_dock" },
          "to": "docked_menu" },
        { "if": { "near": "station.veyra_dock", "within_m": 50000 },
          "to": "remote_hail" }
      ],
      "fallback": "too_far"
    },

    "docked_menu": {
      "kind": "choice",
      "choices": [
        { "id": "take_job",
          "text": "dialogue.choice.take_haul_job",
          "to": "offer",
          "if": { "faction_band": "veyra_authority",
                  "in": ["neutral", "trusted", "ally"] },
          "style": "disabled",
          "disabled_reason": "dialogue.choice.requires_standing" },
        { "id": "rates",
          "text": "dialogue.choice.ask_rates",
          "to": "rates" },
        { "id": "leave",
          "text": "dialogue.choice.leave",
          "to": "bye" }
      ]
    },

    "offer": {
      "kind": "line", "speaker": "npc.mara",
      "text": "dialogue.mara.haul_offer",
      "on_enter": [ { "id": "haul.offer", "quest": "haul_ore_vexa", "do": "offer" } ],
      "next": "offer_choice"
    },

    "offer_choice": {
      "kind": "choice",
      "choices": [
        { "id": "accept",
          "text": "dialogue.choice.accept_job",
          "to": "accept_line",
          "effects": [
            { "id": "haul.accept_quest", "quest": "haul_ore_vexa", "do": "accept" },
            { "id": "haul.accept_flag", "set_flag": "haul.accepted", "value": true },
            { "id": "haul.accept_rep", "reputation": "veyra_authority", "delta": 2 },
            { "id": "haul.accept_affinity", "npc_affinity": "npc.mara", "delta": 3 }
          ] },
        { "id": "decline",
          "text": "dialogue.choice.decline_job",
          "to": "decline_line",
          "effects": [
            { "id": "haul.decline_quest", "quest": "haul_ore_vexa", "do": "decline" },
            { "id": "haul.decline_flag", "set_flag": "haul.declined", "value": true }
          ] },
        { "id": "reconsider",
          "text": "dialogue.choice.reconsider",
          "to": "offer" }
      ]
    },

    "accept_line": {
      "kind": "line", "speaker": "npc.mara",
      "text": "dialogue.mara.haul_accepted", "next": "end_accepted"
    },
    "decline_line": {
      "kind": "line", "speaker": "npc.mara",
      "text": "dialogue.mara.haul_declined", "next": "end_declined"
    },
    "rates": {
      "kind": "line", "speaker": "npc.mara",
      "text": "dialogue.mara.haul_rates", "next": "docked_menu"
    },
    "already": {
      "kind": "line", "speaker": "npc.mara",
      "text": "dialogue.mara.haul_already", "next": "end_in_progress"
    },
    "remote_hail": {
      "kind": "line", "speaker": "npc.mara",
      "text": "dialogue.mara.dock_first", "next": "end_dock_only"
    },
    "too_far": {
      "kind": "line", "speaker": "narrator",
      "text": "dialogue.narrator.out_of_range", "next": "end_out_of_range"
    },
    "refusal": {
      "kind": "line", "speaker": "npc.mara",
      "text": "dialogue.mara.refusal_hostile", "next": "end_refused"
    },
    "bye": {
      "kind": "line", "speaker": "npc.mara",
      "text": "dialogue.mara.bye", "next": "end_bye"
    },

    "end_accepted":     { "kind": "end", "end_id": "accepted" },
    "end_declined":     { "kind": "end", "end_id": "declined" },
    "end_in_progress":  { "kind": "end", "end_id": "in_progress" },
    "end_dock_only":    { "kind": "end", "end_id": "dock_only" },
    "end_out_of_range": { "kind": "end", "end_id": "out_of_range" },
    "end_refused":      { "kind": "end", "end_id": "refused" },
    "end_bye":          { "kind": "end", "end_id": "bye" }
  }
}
```

What this exercises:

- **Hail routing.** `gate` is a `branch` evaluated once per hail:
  hostile band → refusal (no effects, content not a code branch);
  quest already active / stage ≥ 1 → reminder; docked → the menu;
  within 50,000 m (f64) → "dock first"; otherwise `fallback`.
  Arm order is the priority: a hostile player who is docked still
  gets the refusal.
- **Choice gating.** "Take the job" is `disabled` (not `hidden`)
  below `neutral` standing, with a reason key — the player sees the
  lock. The other two choices are unguarded, satisfying the
  every-choice-has-an-exit rule even when the job choice is locked.
- **Offer / accept as effects.** `offer` fires `quest … do: offer`
  on entry; accepting runs four effects in listed order (accept,
  flag, faction reputation, NPC affinity — kept separate per
  §4.2) before entering `accept_line`. Declining stays `offered`
  (quests.md §3.2), so re-hailing offers the job again; the
  `haul.declined` flag lets later content acknowledge it. The
  `reconsider` choice loops back to `offer`, re-firing the
  `offer` effect — a legal no-op the second time (already
  `offered`), which is why effect-node/entry effects must tolerate
  re-entry.
- **A cycle with an exit.** `rates → docked_menu` is a legal cycle;
  `leave` exits it, so the dead-cycle check passes.
- **Distinct endings.** Seven `end` nodes, each with a distinct
  `end_id`, so `talk` objectives and the HUD can tell "accepted"
  from "declined" from "refused".

## 9. Sources

Project sources are cited inline above. External references
consulted (as in `docs/research/quests.md` §13):

- Hagenlocher, *Data-aware Dialogues for Video Games* (2025) —
  dialogue as `f: Label, Vars → Label, Vars` with flat typed
  variables; supports the structured condition/effect model in
  §3–§4 and the integer-variable rule.
  <https://philipphagenlocher.de/post/data-aware-dialogues-for-video-games/>
- Ryan, *A Lightweight Videogame Dialogue Manager* (2016) —
  data-defined dialogue graphs with coherence guarantees enforced
  at authoring time; supports the validation-first design in §6.
  <https://jamesryan.computer/papers/2016_ryan_a_lightweight_videogame_dialogue_manager.pdf>
- Parlance pattern cookbook, *Quest as a state machine* — ordered
  stages, `advance` from effects, `quest_stage >=` as "at or past".
  Supports §3.2 and §4.3.
  <https://orbitope.com/parlance-releases/docs/cookbook/>
- *Quest States and Dependencies* (Crafting Play) — offered /
  accepted / in-progress / resolved transitions; supports the
  decline-stays-offered rule in §4.3.
  <https://crafting-play.vercel.app/game-design/narrative-and-quest-design/quest-states-and-dependencies/>
- *Reputation & Factions* (Game Mechanic Compendium) and
  *Designing Reputation & Faction Systems Players Feel* (Sinfull
  Studios) — hidden scalar behind labelled tiers; supports
  §3.3 / §4.2 (bands derived, never stored).
  <https://compendium.tallmove.com/mechanics/reputation-factions>,
  <https://sinfullstudios.com/reputation-faction-systems-design/>
- Bevy 0.20.1: `Event` → `Message` rename; message-based
  cross-system communication as used in §7.4
  (see `docs/research/gamepad.md` §2.4).
