# Research brief: Factions, reputation, relationships, and hailing

Status: decision-grade recommendation, pre-implementation. No engine code.
Audience: implementer of the faction/reputation plugin (engine) and the
first faction content pack (demo/game). Subordinate to the frozen
contracts in ADR-0001 (crate split), ADR-0006 (contacts/attachments/
docking), and ADR-0007 (versioned snapshot sections), and to
`docs/research/quests.md` where the two overlap. Where this brief and
those documents disagree, they win and the disagreement is flagged
(§10). `docs/research/economy.md` §1 deferred "factions / station
reputation affecting prices" to this work; §5 here is that design.

Inputs read: `requirements.md` (factions, relationships, hailing ships
and stations), `docs/research/quests.md` (§5 factions/reputation,
§6 hailing, §4 event bus), `docs/research/economy.md` (§5 price model,
§8 determinism, §1 non-goals), `docs/research/determinism.md` (§2
ordered iteration, §3 hash-map trap, §6 seeded RNG), ADR-0006
(docking as an `Attachment` constraint), ADR-0007 (`SnapshotSection`
registry).

Current state (verified, not assumed): **none of this exists.** There is
no faction, reputation, NPC-affinity, or hailing code in any crate, and
no event/message bus between systems. `quests.md` sketched reputation
in §5; this brief makes it the authoritative specification for
factions, standing effects, NPC relationships, and hailing, and
resolves the open question quests.md left: how standing touches
prices and docking without breaking the economy's determinism.

---

## 0. Recommendation in one paragraph

Factions are **immutable, data-driven definitions** (`factions.json`);
reputation is a **clamped integer per (player, faction)** in
`[-100, 100]`, and **bands are derived from the scalar at read time,
never stored**. Standing effects (trade price modifiers, docking
permission, service access, NPC aggression) are **data tables keyed by
band**, evaluated when the relevant sim event occurs — trade, dock
request, hail request — never by polling. Every reputation change
arrives as a **typed event** (`ReputationDelta`) on the quest/dialogue
bus from a sim producer (dialogue effect, quest completion, combat
kill), is applied once by the single faction manager, and fans out
through a **depth-1, integer propagation matrix** to related factions.
NPC relationships are a separate per-NPC `affinity` integer, never
auto-coupled to faction reputation. **Hailing is the single entry
point** into all faction/NPC interaction: a range-checked, event-driven
request that resolves to a dialogue tree (or a refusal tree) by band,
docked state, and quest state. All reputation changes are functions of
recorded sim events and a seeded RNG only — no wall clock, no frame
rate, no hash-map iteration (determinism rule, §7).

---

## 1. The faction model

### 1.1 Alignment is a starting disposition, not a permanent type

A faction is not intrinsically "good" or "bad". Each definition
carries a `default_reputation` (the player's starting scalar) and a
`disposition` label for content authors:

| `disposition` | Meaning | Typical `default_reputation` |
|---|---|---|
| `player_aligned` | The faction the player starts inside / expects to work with (home authority) | `+20` (starts in `trusted`) |
| `neutral` | No initial relationship; trade and hail freely, earn standing by deeds | `0` (starts in `neutral`) |
| `hostile` | Starts at war with the player: docks refused, ships may attack on sight | `-55` (starts in `hostile`) |

Disposition is **authoring metadata only**. All runtime behaviour is
driven by the current band (§2), which the player can move across.
This is the deliberate difference from "friendly/hostile/neutral
flags": a hostile faction can be talked down into `wary`, a
player-aligned one can be driven into `hostile` by betrayal, and no
code branch on `disposition` exists anywhere. Content that needs a
faction to be *always* hostile expresses that by making its reputation
unraiseable (no positive effects target it), not by a flag.

### 1.2 What a faction is

A faction is a political owner, not a physics object. It owns things
by id: stations/markets (economy §2.1), NPCs (§4), ships spawned by
the future combat/traffic systems. Bodies never carry a faction; the
game-side spawn binding maps `BodyId` → `faction_id` at spawn, the
same way it maps `BodyId` → `station.veyra_dock` (quests.md §4.1).
The engine knows only string ids and integers.

### 1.3 Faction definition shape

```jsonc
// content/factions.json — one entry per faction, file order is
// the canonical iteration order (interning, §7.3)
{
  "schema_version": 1,
  "factions": [
    {
      "id": "veyra_authority",
      "name": "Veyra Authority",
      "disposition": "player_aligned",
      "default_reputation": 20,
      "aggression": "never",        // never | hostile_band_only | always
      "bands": [                    // §2; must cover [-100, 100] exactly
        { "id": "hostile", "gte": -100, "lt": -40 },
        { "id": "wary",    "gte": -40,  "lt": -10 },
        { "id": "neutral", "gte": -10,  "lt":  10 },
        { "id": "trusted", "gte":  10,  "lt":  40 },
        { "id": "ally",    "gte":  40,  "lt": 101 }
      ],
      "effects": {                  // §5; keyed by band id
        "hostile": { "docking": "refused", "trade_bp": null,
                     "services": [], "hail": "refusal" },
        "wary":    { "docking": "allowed", "trade_bp": 1000,
                     "services": ["trade"], "hail": "wary" },
        "neutral": { "docking": "allowed", "trade_bp": 0,
                     "services": ["trade"], "hail": "default" },
        "trusted": { "docking": "allowed", "trade_bp": -500,
                     "services": ["trade", "quest"], "hail": "default" },
        "ally":    { "docking": "allowed", "trade_bp": -1000,
                     "services": ["trade", "quest", "restricted"],
                     "hail": "default" }
      },
      "relations": {                // §3; directed, depth-1 propagation
        "drifters":        { "stance": "hostile", "propagation_bp": 5000 },
        "sable_raiders":   { "stance": "hostile", "propagation_bp": 0 }
      }
    }
  ]
}
```

Rules:

- `bands` may be overridden per faction, but the five band *ids* in
  §2 are the closed vocabulary conditions and effects use
  (`faction_band` in quests.md §2.4). A faction that needs different
  thresholds changes numbers, not ids.
- `effects` must define every band in that faction's `bands`
  (validator, §8). A missing band is a load error, not a default.
- `trade_bp: null` means "no trade at this band" (the market refuses
  the player), distinct from `0` (trade at base price).
- `aggression` governs *NPC ships* of this faction toward the player
  ship: `hostile_band_only` (the default for most factions) attacks
  only while the player's band is `hostile`; `always` attacks
  regardless of band (pirates); `never` never attacks on sight.
  Aggression is evaluated when a ship is spawned/engaged, from the
  band at that moment — not polled per frame.
- Factions have no money, no AI, and no territory simulation in
  v0.3–v0.4. They are reputation owners and access gates. A faction
  "state" (at war, ceasefire) beyond the propagation matrix is
  explicitly out of scope.

---

## 2. Reputation as a banded score

### 2.1 One integer, clamped, derived bands

- `ReputationState: BTreeMap<interned faction id, i32>`, clamped to
  `[-100, 100]` on every write. Integer, not float: thresholds are
  authored as integers, clamping is exact, and band lookup is a
  comparison, not a rounding decision (mirrors quests.md §5.1).
- **Bands are derived, never stored.** `band(faction) = the band in
  the definition whose `[gte, lt)` contains the scalar`, evaluated at
  use time. A band change is therefore an observable consequence of a
  scalar change, not a separate state that can drift. Save files store
  only the scalar (§9).
- The canonical bands (quests.md §5.2) are:

  | Band | Range | Player-facing meaning |
  |---|---|---|
  | `hostile` | `[-100, -40)` | Refused docking/trade; attack on sight (if `aggression` allows) |
  | `wary` | `[-40, -10)` | Allowed, but surcharged; guarded dialogue |
  | `neutral` | `[-10, 10)` | Baseline; trade at base prices |
  | `trusted` | `[10, 40)` | Discounts, quest access |
  | `ally` | `[40, 100]` | Best prices, restricted services, vouching |

  Boundaries are exact: `-40` is `wary`, not `hostile`; `40` is
  `ally`. Acceptance tests pin every boundary (quests.md §12).

### 2.2 Starting state

On first load (no save), every faction initialises to its
`default_reputation`; a faction with no entry in a save (pack added a
faction) initialises the same way rather than erroring — the reverse
(unknown faction id in a save) is a typed load error (§9).

### 2.3 NPCs default to the faction for gating, not for personality

A station/NPC gates *access* (dock, trade, quest offer) on the
player's faction band. It gates *personal* choices (a choice that
says "Mara vouches for you") on per-NPC `affinity` (§4). Conflating
the two makes every NPC a faction proxy; keeping them apart costs one
map. Affinity never auto-changes when faction reputation changes and
vice versa — authors write both effects explicitly when they want
coupling (quests.md §5.4).

---

## 3. Relationships: faction ↔ faction, NPC ↔ NPC

### 3.1 Faction–faction: static stances, dynamic propagation

Two distinct mechanisms, kept apart:

1. **Stance** (static, from `relations`): how faction A regards
   faction B, independent of the player. Used by the future combat /
   traffic systems to decide NPC-vs-NPC targeting and hauler routing
   reluctance. Vocabulary: `allied | friendly | neutral | wary |
   hostile`. Stance is content; it does not change at runtime in
   v0.3–v0.4 (no faction wars simulation).
2. **Propagation** (dynamic, on player reputation change): when the
   player's reputation with A changes by Δ, each faction B with a
   `relations` entry *from A* receives a damped copy (§6.3). The
   player who betrays Veyra loses standing with their allies; the
   player who helps the Drifters gains a little with whoever trusts
   them. Propagation is the only runtime faction–faction coupling.

### 3.2 NPC–NPC relationships

NPC definitions (quests.md §5.4, extended here) carry an optional
`relations` map:

```jsonc
{ "id": "npc.mara", "name": "Mara Voss", "faction": "veyra_authority",
  "role": "quartermaster", "default_affinity": 0,
  "relations": { "npc.kael": { "affinity": 15 },   // static baseline
                 "npc.sable": { "affinity": -30 } } }
```

- Static pair affinities are **read-only baselines** used by dialogue
  conditions (`npc_affinity` in quests.md §2.4, extended to NPC→NPC
  pairs) and by vouching rules: a choice may require that an NPC's
  relation to the speaker is above a threshold ("Mara vouches for
  you" fires only if Mara trusts you *and* the speaker trusts Mara).
- Dynamic NPC→NPC changes are **not** a system. There is no ambient
  NPC gossip simulation. A dialogue effect may write an NPC–NPC
  affinity override explicitly (`{ "npc_relation": ["npc.a",
  "npc.b"], "delta": 5 }`); the manager clamps it like any affinity
  and emits `NPCRelationChanged`. If authors never write such
  effects, NPC–NPC relations stay static — which is the v0.3 default.

### 3.3 What relationships are not

- Not a graph simulation with ripple effects beyond depth 1.
- Not a source of reputation change by itself: a faction's stance
  toward another faction never moves the player's scalar except via
  the explicit propagation rule on a player-caused change.

---

## 4. NPCs

NPCs are data (quests.md §5.4):

```jsonc
{ "id": "npc.mara", "name": "Mara Voss", "faction": "veyra_authority",
  "role": "quartermaster", "default_affinity": 0,
  "dialogue": { "default": "mara.greeting", "docked": "mara.docked",
                "wary": "mara.wary", "refusal": "mara.refusal" },
  "relations": { "npc.kael": { "affinity": 15 } },
  "voice": "voice.mara" }
```

- `faction` is required: it supplies the default gating band and the
  propagation source for NPC-caused reputation effects.
- `dialogue` maps *entry contexts* to trees. Hailing (§6) selects the
  entry: `refusal` when the band's `hail` effect is `"refusal"`,
  `wary` when it is `"wary"`, `docked` when the player is docked,
  else `default`. A missing context falls back to `default`; a
  missing `default` is a load error.
- `affinity: i32`, clamped to `[-100, 100]`, initialised from
  `default_affinity`. Changed only by `npc_affinity` dialogue/quest
  effects (§6.1).
- `voice` is an opaque presentation key (quests.md §10). NPCs with no
  voice, no portrait, and no rig are fully valid.

---

## 5. Standing effects

Standing effects are the `effects` table (§1.3) applied at the
moment of the relevant sim event. There is no per-frame "standing
system"; each effect is a pure function of `(band, definition)`.

### 5.1 Trade prices (the economy hook)

Economy §5 computes a base `buy_price` / `sell_price` per tick from
stock vs. target. Standing modifies those cached prices **at trade
time**, and only at trade time:

```
delta_bp = effects[band].trade_bp        // null => trade refused
buy_final  = clamp( round_half_away(buy_price  * (10000 + delta_bp) / 10000),
                    commodity.min_price, commodity.max_price )
sell_final = clamp( round_half_away(sell_price * (10000 - delta_bp) / 10000),
                    commodity.min_price, commodity.max_price )
```

- Negative `trade_bp` (trusted/ally) is a discount on buys and a
  premium on sells; positive (wary) is a surcharge both ways. The
  sign convention is one number, so a band can never accidentally
  discount buys while taxing sells.
- The economy's cached prices are **never rewritten** by reputation.
  The tick function (economy §6.4) stays faction-blind; the modifier
  is a pure function of the band at transaction time. This preserves
  economy determinism: the tick is still a function of
  `(seed, tick, recorded events)`, and a trade event records
  `(band, delta_bp, effective price)` so replay reproduces the wallet
  exactly (economy §8.3).
- `trade_bp: null` (hostile) rejects the trade before any state
  change, with the same atomicity guarantee as insufficient funds
  (economy §3.1). The UI shows "No trade with the hostile".
- A market's controlling faction is a new optional field on the
  market definition (`faction: "veyra_authority"`; absent =
  independent, band always `neutral`, `trade_bp: 0`). This is the
  only economy content change this brief requires; the tick itself is
  untouched.
- **Trades do not change reputation in v0.3–v0.4.** Volume-based
  favouritism is a feedback loop that would make the economy a
  function of reputation history; reputation is earned from deeds
  (quests, combat, dialogue), not from being a good customer.

### 5.2 Docking permissions

Docking is an ADR-0006 `Attachment` constraint — physics, not policy.
Faction gating sits *in front* of capture:

1. A dock request (player aligns with a port) is a sim event.
2. The faction manager checks `effects[band].docking` for the
   carrier's faction: `allowed` → the docking layer proceeds;
   `refused` → the docking layer never attempts capture; a
   `DockingDenied { carrier, faction, band }` event is emitted and
   the hail entry resolves to the refusal dialogue (§6.3).
3. No code branch in the physics/attachment layer knows about
   factions. `Docked` / `Undocked` remain the only attachment facts.

`hostile` is the only `refused` band in the canonical table; a
faction may author `refused` for `wary` too (a closed harbour), and
the mechanism is identical.

### 5.3 Access: services and dialogue

- `services` gates docked-station UI panels: `trade` (market panel),
  `quest` (quest offers from station NPCs), `restricted` (elite
  dialogue trees, e.g. a faction-leader audience). The panel checks
  the list at open time (an event), not per frame.
- Dialogue choice visibility uses the existing `faction_band` /
  `reputation` conditions (quests.md §2.4). A choice with
  `style: "disabled"` and a `disabled_reason` key ("Requires rank
  Trusted") shows the lockout; `hidden` conceals it. Standing never
  rewrites a tree; it only changes which guards pass.

### 5.4 Aggression and hailing tone

- Ship aggression: §1.3 `aggression`, evaluated at spawn/engage from
  the current band. A ship that is `hostile_band_only` stops being a
  threat the moment the player's band leaves `hostile` — it will
  break off and (if hailable) hail instead.
- Hailing tone: `effects[band].hail` selects the entry context
  (`default` / `wary` / `refusal`, §4). Tone is content; the hail
  system has no band-specific code beyond the table lookup.

### 5.5 Summary table (canonical defaults)

| Band | Docking | Trade | Services | Hail | Aggression* |
|---|---|---|---|---|---|
| `hostile` | refused | none (`null`) | none | refusal tree | attacks |
| `wary` | allowed | +10% (`+1000 bp`) | trade | wary tree | no |
| `neutral` | allowed | base (`0`) | trade | default | no |
| `trusted` | allowed | −5% (`−500 bp`) | trade, quest | default | no |
| `ally` | allowed | −10% (`−1000 bp`) | trade, quest, restricted | default | no |

\* Only when the faction's `aggression` is `hostile_band_only` or
`always`; `never` factions never attack regardless of band.

---

## 6. Hailing ships and stations — the interaction entry point

Hailing (quests.md §6) is the **only** way the player starts a
faction or NPC interaction. There is no separate "talk" system, no
ambient NPC chatter, and no faction menu: hail → dialogue tree →
effects → reputation/quest changes. Every standing effect in §5 is
reached through a hail (refusal, docked services, quest offers) or
through a sim event a hail started (combat after a `hostile` ending).

### 6.1 Hailable bindings

Game-side, at spawn (engine never knows what a station is):

```jsonc
{ "hailable_id": "station.veyra_dock", "body": "<spawn binding>",
  "kind": "station", "faction": "veyra_authority", "npc": "npc.mara",
  "range_m": 50000, "requires_docked": false, "cooldown_s": 0 }
```

- `range_m` is checked in **f64 from `PhysicsWorld`** (player ship
  barycentric position vs. target position), never from render
  transforms (ADR-0002). Stations: generous (50 000 m); ships:
  ~5 000 m.
- `requires_docked` hailables (station NPCs) become available only
  while `Docked` holds for that carrier; `range_m` is meaningless for
  them (the dock menu *is* dialogue). `Undocked` closes any open
  docked session as `interrupted` and removes them.
- One session at a time. Hailing a second target while a session is
  open queues the request (authored per hailable) or refuses with a
  HUD note. Per-hailable `cooldown_s` prevents spam-hailing for
  repeatable rewards.

### 6.2 The hail flow (event-driven)

```
player input ──► HailRequested { hailable_id, at_step }
                   │
                   ▼  faction manager validates (event handler, not poll)
          range (f64) · docked state · cooldown · one-session rule
                   │
          ┌────────┴─────────┐
          ▼                  ▼
     invalid            valid
  HailRefused         Hailed { target_id, hailable_id }
  (reason: out_of_range / docked_required / cooldown / busy)
                          │
                          ▼  entry selection (§4, §5.4)
              dialogue tree + entry node by:
              band.hail (refusal / wary / default) · docked · quest state
                          │
                          ▼
              DialogueOpened → DialogueLine* → DialogueEnded
                          │
                          ▼  effects (quests.md §2.4)
              quest.* · reputation · npc_affinity · …
```

- **Validity is checked at request time, in the handler.** The UI
  may show a hint list of hailables (advisory `HailAvailable`,
  invalidated by `Docked`/`Undocked`/target destruction), but it is
  never authoritative: a hint that has gone stale produces a
  `HailRefused { out_of_range }`, never a dialogue. This is what
  keeps hailing event-driven rather than a per-frame polling loop
  mutating state.
- **Refusal is content, not a special case** (quests.md §6.3). A
  `hostile` band resolves to the authored `refusal` tree ending in
  `end_id: "refused"` with no effects. No band branch in code.
- **Ship-to-ship hailing** is identical with `kind: "ship"`. A
  `hostile` ending's effects may `spawn_message` a `CombatEngage`
  request to the future combat system; dialogue never damages ships
  directly.
- **Auto-offer:** when a hail opens a tree whose entry passes the
  quest's `offer.when` guard (quests.md §3.2), the `effect` node
  offers the quest. Hailing is how quests enter the world.

### 6.3 What hailing is not

- Not a trade UI: trade is a docked market panel (§5.1); hailing a
  station NPC opens dialogue, and dialogue may *offer* to open the
  market panel (an effect), but prices are never set in dialogue.
- Not a physics interaction: hailing neither moves nor constrains
  the target body. Docking is the only physical interaction, and it
  is gated (§5.2), not performed, by reputation.

---

## 7. How reputation changes propagate — events, not polling

### 7.1 The single-writer rule

Only the **faction manager** mutates `ReputationState` and
`NPCAffinityState`. Producers never write the scalar; they emit
`ReputationDelta` requests on the bus (quests.md §4.2):

```
ReputationDelta  { faction_id, delta: i32, cause, source_seq }
  cause: DialogueEffect | QuestCompleted | QuestFailed |
         ShipDestroyed | Discovery | Manual   // Manual: debug only
```

- Dialogue `reputation` effects, quest `rewards` / `on_complete` /
  `on_fail` effects (quests.md §2.4, §3.3), and combat kills
  (`ShipDestroyed { victim_faction, attacker }` → `+delta` against
  the victim's faction, `−delta` against the attacker's allies per
  `relations`, only when the attacker is the player) are the only
  producers in v0.3–v0.4. Trade and scanning do not produce deltas
  (§5.1, economy §9.3 discovery bonus is a market production change,
  not reputation).
- The manager applies deltas in **message emission order**, one at a
  time, clamping each write, then emits `ReputationChanged
  { faction_id, from, to, band_from, band_to, cause,
  propagated_from? }`. Consumers (HUD, dialogue guards, price
  modifier, docking gate) read the state or the message; none
  re-polls a source system.
- Illegal or unknown-faction deltas are dropped with a debug warning
  (content validation §8 catches them at load; runtime never panics).

### 7.2 Why no polling

A polled design ("every second, check whether the player killed
enough raiders") re-derives facts the sim already knows, can
double-count on save/load, and couples faction state to frame rate.
The event design makes reputation a **pure function of the recorded
event log**: replay the same `ReputationDelta` sequence in the same
order and the same scalars result. Band changes, price modifiers,
and docking refusals are all *consequences* read at action time.

### 7.3 Propagation: depth 1, integer, ordered

When faction A's scalar changes by Δ (from a primary delta):

1. For each entry in `A.relations`, **in definition file order**,
   compute `prop_delta = round_half_away(Δ × propagation_bp / 10000)`.
   `|propagation_bp| ≤ 10000` is enforced by the validator.
2. If `prop_delta ≠ 0`, apply it to B (clamped), emitting a separate
   `ReputationChanged` with `propagated_from: A` and
   `cause: Propagation`.
3. **No recursion.** B's propagated change does not propagate to C.
   This truncation (quests.md §5.3) keeps effects local, predictable,
   and testable; a "ripple" that can circle back is a feedback loop
   with no authorable bound.
4. Propagation is computed from the **stored** change (`to − from`
   after clamping), not the raw Δ: if A is already at `100`, a `+5`
   delta stores `+0` and propagates nothing — a saturated faction
   does not push its allies up for free. (This is the one place
   clamping order matters; tests pin it.)
5. NPC affinity never propagates to faction reputation and vice
   versa. A `reputation` effect and an `npc_affinity` effect are two
   explicit writes, authored together when the author wants them
   together.

### 7.4 The determinism rule

> **All reputation changes come from sim events, applied in emission
> order by the single faction manager, using integer arithmetic and
> definition-file order only. The same (content version, seed,
> initial state, recorded event log) reproduces the same reputation,
> band, and affinity state bitwise.**

Concretely (mirroring determinism.md and economy.md §8):

- **Integer only.** Reputation, affinity, `propagation_bp`, and
  `trade_bp` are integers. The only division is the §7.3 rounding,
  specified as half away from zero (`i32` arithmetic, no f64).
- **Ordered iteration.** Factions and relations are stored in
  definition order (interned `u32` ids, `Vec`-indexed state), never
  in `HashMap` iteration order. `BTreeMap` keyed by interned id is
  acceptable for serialisation; iteration for propagation uses the
  definition order.
- **Events are stamped.** Every `ReputationDelta` carries the
  physics `step_count` at production and a monotonic producer `seq`
  (quests.md §4.2 idempotency rule); duplicate `seq`s are dropped,
  never double-applied. Save/load happens only at a substep boundary
  after the manager has drained messages (ADR-0007 §2).
- **Seeded RNG only, and only where randomness is authored.** The
  faction system itself has no RNG: given the event log, outcomes
  are fixed. If a future system randomly selects a faction for a
  spawn/encounter, it draws from a dedicated seeded stream (same
  xorshift64* construction as economy §8.2, separate seed) inside the
  sim step, in fixed order — never `thread_rng`, never in a render
  system. Wall clock and frame rate never enter reputation.
- **Band is derived, so there is nothing extra to desync.** Two runs
  with the same scalars have the same bands, prices, and docking
  decisions by construction.

---

## 8. Content authoring and validation

- Packs are directories of JSON (quests.md §7): `content/factions.json`,
  `content/npcs.json`, plus a `faction` field on market definitions
  (economy §4) and `hailable` bindings in the game spawn code.
  Adding a faction is a data edit plus, if desired, dialogue trees;
  no Rust, no rebuild.
- The validator (quests.md §7, extended) rejects, with file/field
  naming errors:
  - duplicate faction/NPC/hailable ids; dangling references
    (NPC → faction, hailable → faction/NPC, relation → unknown id,
    dialogue entry → missing tree/node);
  - `bands` that do not cover `[-100, 100]` exactly (gaps/overlaps,
    `lt ≤ gte`, unknown band ids);
  - `effects` missing a band, `trade_bp` outside `[-5000, 5000]`,
    `propagation_bp` outside `[-10000, 10000]`, `docking`/`hail`
    values outside their closed vocabularies;
  - `default_reputation` outside `[-100, 100]`; NPC `faction` missing.
- Localisation by key, as everywhere (quests.md §7): faction names
  and band labels are keys, not inline strings, in the final pack.
- One worked example ships with the first pack: Veyra Authority
  (`player_aligned`, +20), the Drifters (`neutral`, 0, propagation
  0.5 both ways with Veyra), and the Sable Raiders (`hostile`, −55,
  `aggression: always`), with Mara Voss (Veyra quartermaster) as the
  first NPC — the same cast as quests.md §9, so the two briefs'
  examples agree.

---

## 9. Save/load

Per quests.md §8 (which wins on storage layout), reputation and
affinity ride the single ADR-0007 `"quests"` section, version 1:

```
section "quests", version 1:
  quest_instances: { ... }                       // quests.md §8
  reputation:      { faction_id: i32 }
  npc_affinity:    { npc_id: i32 }
  npc_relations:   { "npc.a|npc.b": i32 }        // dynamic overrides only
  variables:       { ... }
  content_spec_version: u32
```

- Stored **only** at a substep boundary, after the faction manager
  has drained all `ReputationDelta` messages for the frame.
- Definition files are not saved; the pack is reloaded and
  `content_spec_version` checked. Unknown faction/NPC ids in a save
  are a typed load error; factions present in the pack but absent
  from the save initialise from `default_reputation` / 
  `default_affinity`.
- No bitwise determinism claim beyond the event-log rule (§7.4):
  round-trip equality of the section payload is the acceptance test.
  Bands are recomputed on load from the scalars.

---

## 10. Open questions and flagged disagreements

1. **Storage host (resolved in favour of quests.md).** quests.md §8
   lumps reputation into the `"quests"` section; a separate
   `"factions"` section would be cleaner if factions ever shipped
   without quests. This brief does not split it — splitting is a
   version bump of the section, not a design change. Flagged so the
   implementer does not create both.
2. **Combat kill deltas.** §7.1 specifies kill → reputation, but
   combat does not exist yet. Until it does, the only kill producer
   is a test harness; the delta table (how much a kill is worth, per
   faction) is deferred to the combat brief and must be data, not
   code.
3. **Faction wars / dynamic stances.** Out of scope (§1.3). If a
   future brief makes stances dynamic, propagation must be re-audited
   for feedback loops before landing.
4. **Multiplayer.** Reputation becomes per-player and
   `ReputationChanged` server-authoritative (quests.md §11, ADR-0009);
   the single-writer rule becomes "the server is the manager". No
   design change expected.

---

## 11. Phasing and acceptance tests

1. **Core + one vertical slice** (with quests.md §11.1): pure
   faction manager + validator, `factions.json`/`npcs.json`, hailing
   against the v0.2 station, Veyra + Mara. Proves bands, effects
   lookup, and the `ReputationChanged` drain before combat exists.
2. **Standing in the economy** (with economy v0.3): `faction` on
   markets, §5.1 trade modifier, docking gate (§5.2). Tick untouched.
3. **Combat hooks**: kill deltas, aggression evaluation, hostile
   hail endings wired to `CombatEngage`.
4. **NPC relations**: vouching conditions, `npc_relation` effects.

Headless acceptance tests (`stellar-engine`, no Bevy):

- Band boundaries: `-41/-40`, `-11/-10`, `9/10`, `39/40` map to the
  correct bands; scalar clamps at `±100` on every write.
- Propagation: A→B damped and rounded half away from zero; depth-1
  only (A→B does not move C); propagation uses stored (clamped)
  change, not raw Δ; order follows definition file order.
- Effects: `trade_bp` modifier applied to cached prices, clamped to
  `[min_price, max_price]`, `null` refuses atomically; docking
  `refused` never reaches the attachment layer.
- Events: duplicate `seq` deltas dropped; illegal/unknown-faction
  deltas no-op with warning; no polling — applying the same event
  log twice yields identical state.
- Hailing: out-of-range / not-docked / cooldown / busy refusals;
  entry selection by band (`refusal` / `wary` / `default`) and docked
  state; docked session interrupted by `Undocked`.
- Validation: every §8 check rejects a crafted bad pack naming the
  file and field; the §8 worked example passes.
- Save: `"quests"` section round-trips exactly; bands recompute on
  load; unknown ids are typed errors.

---

## 12. Sources

Project sources are cited inline above. External references consulted
(the same set quests.md §13 verified for the reputation model):

- *Reputation & Factions* (Game Mechanic Compendium) and
  *Designing Reputation & Faction Systems Players Feel* (Sinfull
  Studios) — hidden scalar behind labelled tiers, thresholds gating
  content, faction–faction propagation via a weighted graph.
  Supports §2 (bands) and §3/§7.3 (propagation truncated to depth 1).
  <https://compendium.tallmove.com/mechanics/reputation-factions>,
  <https://sinfullstudios.com/reputation-faction-systems-design/>
- Ryan, *A Lightweight Videogame Dialogue Manager* (2016) — data-
  defined dialogue graphs with coherence enforced at authoring time.
  Supports §6 (hailing as a dialogue entry point) and §8 validation.
  <https://jamesryan.computer/papers/2016_ryan_a_lightweight_videogame_dialogue_manager.pdf>
- Egosoft, *X Rebirth* economy design (producer/consumer wares,
  simulated transport rather than top-down pricing) — the economy
  model standing prices modify, not replace (economy.md Source 1).
  <https://www.pcgamesn.com/interview-egosoft-how-x-rebirth-rebooting-space-genre>
- Internal contracts: `docs/research/quests.md` (§4 event bus,
  §5 reputation sketch, §6 hailing), `docs/research/economy.md`
  (§5 price model, §8 determinism, §1 deferral), 
  `docs/research/determinism.md` (§2 ordered iteration, §3 hash-map
  trap, §6 seeded RNG), ADR-0006 (docking as `Attachment`), ADR-0007
  (`SnapshotSection`).
