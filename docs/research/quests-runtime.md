# Quest/dialogue runtime integration

Status: implementation specification; no runtime code is changed by this document.
It refines `docs/research/quests.md` against ADR-0001, ADR-0006, ADR-0007, and
ADR-0013. The existing `crates/stellar-demo/src/quests.rs` supplies the pure
`QuestManager`, `QuestRuntime`, definitions, validation, and initial tests, but
there is not yet a Bevy event bus, dialogue session runner, hailing adapter,
snapshot section, or quest UI.

## 1. Target module layout

Keep the core game-agnostic and the Rhai VM out of the engine.

```text
crates/stellar-engine/src/quests/
  model.rs       QuestDef, QuestRuntime, conditions, effects, quest events
  manager.rs     atomic transitions, objective counting, change journals
  dialogue.rs    dialogue definitions, DialogueSession, intents, validation
  events.rs      sequenced GameEvent envelope and outbound message types
  plugin.rs      QuestPlugin, resources, fixed-step adapter systems
  snapshot.rs    version-1 "quests" SnapshotSection codec
  script_api.rs  script-agnostic quest views/commands and binding descriptors

crates/stellar-demo/src/quests/
  mod.rs         DemoQuestPlugin and content registration
  content.rs     JSON packs, stable ids, localisation keys, id -> BodyId bindings
  hailing.rs     Hailable registry, range/dock/cooldown adaptation
  script.rs      Rhai registration and ScriptCommand draining
  ui.rs          hail list, dialogue panel, and quest tracker view models
```

The current demo `quests.rs` is the source to move/split into the engine core;
it is not a second implementation. `main.rs` only composes plugins and schedule
sets. `save.rs` remains the save-slot owner, but uses the engine's section
registry (or an equivalent list of all sections) for every save and load.
`stellar-scripting` remains generic VM/loader/reload machinery; quest logic and
quest definitions do not live there.

## 2. Ownership and frame order

`ResMut<QuestManager>` is the sole writer of quest instances, flags, variables,
reputation, affinity, inventory, and credits. UI, scripts, docking, scanning,
and combat only send requests. The manager returns a structured effect/change
journal; the Bevy adapter emits outbound messages. The pure manager never
writes a bus directly.

`DialogueSession` is transient and manager-owned. `HailableRegistry` is
demo-owned and maps stable content ids to the current `BodyId`; it is rebound
at spawn/load. `WorldFacts` is rebuilt by an adapter from committed physics and
attachment state, including f64 distances, never render `Transform`s.

At each committed substep boundary, use this deterministic order:

1. Run fixed-step scripts in `BTreeMap` script-path order. Bindings read the
   last committed view and enqueue commands; they do not mutate the manager.
2. Domain adapters emit sequenced domain events in canonical order (physics
   contact order, then scanner/mining/combat/docking adapters).
3. The quest manager drains the single inbound queue in sequence order and
   applies each event/command atomically.
4. Emit `QuestChanged`, `ObjectiveUpdated`, dialogue, reputation, and hail
   notifications from the journal. Notification hooks may enqueue commands for
   the next boundary, but cannot re-enter the manager.
5. Save only after step 3/4. UI and presentation read the committed result in
   the render phase.

A reload swaps one whole script generation at a substep boundary. It never
replays quest definitions or authoritative script globals.

## 3. Event bus

Use Bevy 0.20 `Message`, not `Event`. A single `GameEvent` message avoids
independent, unordered readers for different event types:

```rust
GameEvent {
    seq: u64,          // host-assigned, monotonically increasing
    sim_step: u64,
    producer: String,  // stable producer namespace
    kind: GameEventKind,
}
```

`GameEventKind` carries typed payloads named `ScanCompleted`,
`ResourceCollected`, `Docked`, `Undocked`, `ShipDestroyed`, `CombatDamaged`,
`HailRequested`, `QuestCommand`, and `DialogueIntent`. Domain events contain
`BodyId`s and stable tags, never `Transform`s. `QuestCommand` contains the
closed quest/effect action; `DialogueIntent` contains advance, choose by stable
choice id, or cancel. Producers own their domain facts: docking emits docking
facts, and the quest manager does not infer them from presentation state.

Each event has an idempotency key `(producer, seq)`. The manager records
per-producer cursors because events are drained in order; duplicates are
dropped without counting. Scan objectives additionally deduplicate distinct
`BodyId`s, since a repeated scan is a new event but not new progress. The
current limited `QuestEvent` (`Flag`, `Dock`, `Mine`, `Deliver`) must be extended
for the other objective types before adapters are connected.

Outbound typed messages are `DialogueOpened`, `DialogueLine`, `DialogueEnded`,
`QuestChanged`, `ObjectiveUpdated`, `ReputationChanged`,
`HailAvailabilityChanged`, and `QuestHook`. `DialogueLine` carries only opaque
audio/viseme/animation/portrait keys; presentation plugins consume it without
gating dialogue progression.

## 4. Hailing entry points

A demo `Hailable` binding contains `hailable_id`, current `target_id`,
`target_tag`, `kind`, optional `npc_id`, dialogue entry selector, `range_m`,
`requires_docked`, `cooldown`, and busy policy. Content uses ids such as
`station.veyra_dock`, not allocated `BodyId`s.

All entry points converge on `HailRequested`:

* **Input/UI:** a new Interact binding (`E` / Xbox South) selects an available
  target. The hail list sends the stable hailable id. `H` remains the HUD toggle.
* **Dock menu:** a successful authoritative dock transition enables station
  entries; the dock menu sends the same request. `Undocked` interrupts a docked
  session and removes those entries.
* **Script:** `hail(hailable_id)` enqueues the same request. `on_hail` is a
  notification hook, not a second quest-mutation path.

The hailing adapter checks the current binding, f64 physics distance, docking
state, cooldown, target existence, and the one-session limit. A second hail is
queued or refused according to the binding; it never opens a concurrent session.
Range loss interrupts a remote session, destruction interrupts either kind, and
undocking interrupts a docked session. Entry conditions select normal, quest,
or authored hostile-refusal trees; reputation does not cause a hard-coded UI
branch. Cooldowns and auto-advance use authoritative sim steps, not wall time.

## 5. Quest state in snapshots

Register one section named `"quests"`, version `1`. Its payload contains the
complete authoritative `QuestRuntime` plus the event cursors needed to avoid
double-counting after load:

```json
{
  "content_spec_version": 7,
  "quests": {
    "haul_ore_vexa": {
      "state": "active",
      "stage_index": 1,
      "objective_progress": { "mine_iron": 10, "dock_vexa": 1 },
      "scanned_body_ids": [42],
      "started_step": 100,
      "completed_step": null,
      "declined_step": null
    }
  },
  "flags": { "survey.intro_seen": true },
  "variables": { "haul.conversations": 2 },
  "reputation": { "veyra_authority": 8 },
  "npc_affinity": { "npc.mara": 3 },
  "inventory": { "iron_ore": 0 },
  "credits": 1200,
  "event_cursors": { "physics": 123, "scanner": 45 }
}
```

Use ordered maps/arrays and integer sim steps for timers. Add the timestamp and
cursor fields missing from the current `QuestInstance`; do not serialize dialogue
history, session ids, hail availability, message queues, UI selection, script
VM frames, or render state. Active dialogue is closed as interrupted on load,
and the player re-hails.

The codec validates into a fresh value before assignment: unknown quest ids,
out-of-range stages, invalid counts, and a mismatched `content_spec_version`
are typed errors. A newer section version is rejected without changing live
state. For quest-enabled saves, a missing `quests` section is a `MissingSection`
error; pre-quest saves require an explicit migration to empty state rather than
silent acceptance. All quicksave, manual-slot, and autosave paths include this
section, and load stages demo, quest, and other sections before swapping any of
them. Inbound pre-load messages must be discarded or generation-tagged so they
cannot mutate restored state.

The dormant `stellar_scripting::state::ScriptState::quests` map is not an
authoritative second store. Remove it in the scripting refactor or reduce it to
a non-persisted view; the only quest payload is `sections.quests`.

## 6. Rhai script bindings

The engine exposes script-agnostic views and command descriptors; the demo
registers the Rhai functions through `stellar-scripting`'s generic registration
API. Reads are refreshed from the last committed manager state. Mutators return
`true` when a valid command was queued, not when a later transition succeeded;
rejections set `last_error()` without panicking.

| Binding | Tier and contract |
|---|---|
| `quest_state(id)` | READ: `unavailable`, `offered`, `active`, `complete`, `failed`, or `""` for unknown id. |
| `quest_stage(id)`, `quest_progress(id, objective)` | READ: integer stage/progress, with documented not-started sentinel. |
| `active_quests()` | READ: sorted quest ids. |
| `get_flag(name)`, `get_var(name)`, `faction_standing(faction)` | READ: committed shared values. |
| `quest_offer(id)`, `start_quest(id)` | COMMAND: `Offer` and `Accept`; prerequisites and legal edges remain manager-enforced. |
| `complete_quest(id)`, `fail_quest(id)` | COMMAND: request the corresponding legal transition; never force an invalid state. |
| `set_flag`, `set_var`, `add_var`, `adjust_reputation`, `grant_item`, `grant_credits` | COMMAND: structured effects through the same atomic manager path as dialogue. |
| `hail(id)`, `dialogue_advance()`, `dialogue_choice(choice_id)`, `dialogue_cancel()` | COMMAND: the same hail/dialogue intent path as input and UI. |

`on_hail`, `on_quest_offer/accept/stage/complete/fail`, and
`on_dialogue_start/end` deliver read-only map payloads after commit. Scripts may
enqueue the next boundary's commands, but cannot directly edit `QuestRuntime`.
Do not expose `define_quest`, `set_quest_state`, raw `BodyId` quest targets, or
Rhai globals as authoritative quest state. Script-local durable variables stay
in the separate scripting section; shared quest variables stay in `"quests"`.

## 7. UI contract

The UI is a read-only projection of committed state:

* `HailList` consumes `HailAvailabilityChanged`, sorted by stable id, and shows
  range/docked status supplied by the f64 adapter.
* `DialoguePanel` renders the current session's speaker and localisation key,
  with hidden versus disabled choices and `disabled_reason`. Keyboard and
  gamepad write the same `DialogueIntent`; gamepad navigation is presentation
  state and selection is sent by stable choice id.
* `QuestTracker` derives title/stage/objective progress from quest views and
  updates after the manager drain. Custom `set_objective` text is presentation
  only and must not become a second quest objective store.

Audio, visemes, portraits, and animation are optional consumers of
`DialogueLine`/effect requests. Text-only operation has identical quest and
dialogue behavior.

## 8. Tests and acceptance

1. **Pure engine core:** retain the current manager tests and add every legal
   and illegal transition, atomic effect failure, stage/reward ordering,
   condition boundaries, dialogue guard/fallback/choice filtering, effect
   ordering, cancellation, and auto-advance by sim step.
2. **Bus/objectives:** duplicate `(producer, seq)` events count once; repeated
   scans of one body count once; mining caps at authored counts; delivery checks
   inventory and consumes only on successful completion; kill/damage events
   filter the player attacker and target tag.
3. **Headless Bevy plugin:** message registration and ordered drain, one-writer
   enforcement, committed outbound journals, f64 hail range, docked gating,
   cooldown/busy policy, target destruction, undock/range interruption, and no
   `Transform` in gameplay messages.
4. **Snapshots:** real JSON `Snapshot` round-trip for every runtime field and
   cursor; content/version/unknown-id failures leave live state untouched;
   missing-section policy; active session discarded; pre-load events rejected;
   every save-slot class includes `"quests"`.
5. **Scripting:** descriptor arity/type tests for every binding; invalid input
   returns false and sets `last_error`; reads see committed state; writes are
   applied exactly once at a boundary; reload preserves quest state and script
   order is deterministic; forbidden direct quest/render/I/O access is absent.
6. **UI and vertical slice:** pure view-model tests for choice visibility and
   tracker progress, plus a headless hail -> dialogue accept -> event objective
   -> snapshot/load -> re-hail flow using mocked scan/mine/combat producers.

Run `cargo test -p stellar-engine`, `cargo test -p stellar-scripting`, and
`cargo test -p stellar-demo`, plus the existing dependency-boundary checks. No
bitwise determinism claim is made for quest state; exact section round-trip and
ordered event behavior are the acceptance criteria.
