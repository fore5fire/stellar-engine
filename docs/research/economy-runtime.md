# Economy runtime integration

- **Status:** Research / implementation contract. No engine code.
- **Parent specification:** `docs/research/economy.md`.
- **Related contracts:** `docs/research/determinism.md`,
  `docs/research/docking-nav.md`, `docs/research/scanning.md`,
  `docs/research/scanning-runtime.md`, `docs/research/mining-runtime.md`,
  and ADR-0007 (`docs/adr/0007-snapshot-schema.md`).
- **Scope:** fixed-step market scheduling, atomic player trading, NPC
  haulers and their docking adapter, scan/mining event interfaces, and
  save/replay integration. Balance numbers remain those of the parent
  brief unless a runtime correction is called out explicitly.

## 0. Current state and required corrections

`crates/stellar-demo/src/economy.rs` currently contains the pure
commodity/market definitions, stock-relative pricing, slew limiting, and
basic ticks. It does **not** yet contain content loading, wallet/cargo,
haulers, external events, or snapshot integration. The runtime below is
therefore an extension of that core, not a claim that the feature exists.

The following integration decisions prevent the runtime from drifting
from the other runtime specifications:

1. **Use the parent brief's five-phase economy tick, not the current
   core's per-listing price update.** The current `economy_tick` does
   production, consumption, and pricing together for each listing. The
   runtime must first complete production and consumption for all
   listings, then complete docked hauler transfers, then recompute all
   prices, and only then apply external events. This ordering is
   observable when a hauler and a player trade in the same tick.
2. **The demo's present docking adapter is not sufficient for eight
   NPCs.** `main.rs` has a single `StationRuntime` and a frame/dwell-based
   docking path. Player and NPC capture must use the authoritative
   attachment/capture contract from ADR-0006 and `docking-nav.md`; the
   render-only `DockState` is a mirror, not the authority. No hauler may
   teleport between markets.
3. **The generic `npc.rs` trade mission is not an economy route solver.**
   Its `TradeMission` carries a fixed route and cargo manifest and chooses
   destinations with its own RNG. Economic haulers instead choose from
   current public market quotes. Reuse the NPC guidance/docking adapter
   where useful, but do not use two independent route-selection/RNG
   policies for the same hauler.
4. **Scanning follows `scanning-runtime.md`, not a second scanner.** The
   economy's `ScanReport` is an adapter data contract. Scan completion is
   deterministic and does not draw RNG. Hidden `ScanProfile` truth is not
   serialized or read directly by market logic; economy consumes a
   record/report derived by the scanning layer.
5. **Save all sections together.** The current `SaveManager` threads only
   the `demo`/`ShipControl` section. Economy, scanning, mining, and any
   future runtime sections must be staged and committed atomically through
   every quicksave, manual-slot, autosave, and load/fallback path.

## 1. Authoritative state and event model

The generic core uses interned integer IDs, never string hashing during a
tick. Market and commodity order is content order; hauler order is stable
content/spawn order. Ordered `Vec`s and `BTreeMap`/`BTreeSet` are required
where iteration can affect state or serialized bytes.

Conceptually, the extended state is:

```text
EconomyState {
    tick: u64,                         // completed economy ticks
    rng_state: u64,                    // dedicated, non-zero economy stream
    markets: Vec<MarketState>,         // content order
    wallet: u64,                       // player credits; never f64 money
    hold: BTreeMap<CommodityId, u32>,  // units; capacity is tonnes
    ledger: VecDeque<Transaction>,     // last 200, HUD/presentation
    haulers: Vec<HaulerState>,         // stable hauler order
    discovery_claimed: BTreeSet<(MarketId, CommodityId)>,
}

MarketState {
    stocks: Vec<u32>,
    prices: Vec<u64>,       // base cached price used by the price model
    buy_prices: Vec<u64>,   // cached quote used by UI/routes/trades
    sell_prices: Vec<u64>,
}

HaulerState {
    id: HaulerId,
    body_id: BodyId,        // demo adapter mapping; stable across save/load
    phase: HaulerPhase,
    origin: MarketId,
    destination: Option<MarketId>,
    commodity: Option<CommodityId>,
    cargo_units: u32,
    purse: u64,
}
```

`HaulerPhase` covers idle, travelling to origin, docked/loading, travelling
to destination, docked/unloading, and return/idle. The core may use opaque
hauler/market IDs; the demo adapter owns the `BodyId` and physics mapping.

Every market-mutating external action is an event with
`(step_count, sequence, economy_tick)`. The sequence is the order in which
resolved actions were recorded for that substep. Event kinds include:

- `PlayerTrade { market, commodity, direction, requested_units }`;
- `ScanDiscovery { body, commodity, market, report_eligibility }`;
- `MiningCargo { commodity, units }` (the future mining adapter);
- resolved dock/undock notifications for haulers, which update their
  flight/docking state before the docked-transfer phase.

Player input and HUD code emit intents; they do not mutate market state
directly. The fixed-step adapter resolves those intents into events. A
replay logs the **resolved** events, not merely key presses or frame
callbacks.

## 2. Fixed-step market scheduling

### 2.1 Cadence and boundary

The default is one economy tick per **600 physics substeps** (600 simulated
seconds with the demo's 1 s substep). The cadence is content-tunable but
must be an integer number of substeps. The first tick occurs after the
first complete cadence interval, not at spawn `step_count == 0`:

```text
is_due = step_count > 0 && step_count % economy_substeps == 0
```

`PhysicsWorld.step_count` is the only clock. `Time::delta_secs`, frame
count, render interpolation, wall-clock time, and warp do not schedule an
economy tick. Warp changes how many fixed substeps a frame executes; it
never changes which substeps are due.

The demo loop must call the economy adapter once per completed substep,
not once per frame and not with a frame-sized batch:

```text
for each resolved fixed substep:
    advance physics/contact and authoritative attachment state
    advance hauler guidance and scan/mining adapters; record resolved events
    reconcile hauler dock/undock notifications
    if is_due(step_count):
        economy_tick(state, content, events_for_this_substep)
    else:
        apply_external_events(state, events_for_this_substep)
    publish a read-only UI view
    snapshot only at this completed-substep boundary
```

A frame that executes 1,200 substeps executes 1,200 separate adapter
calls. It must not collapse them into one tick or one event batch. If the
existing accumulator cap drops backlog, that policy remains visible in
the physics/input log; the economy follows actual executed substeps and
must not invent missed ticks.

### 2.2 Exact tick order

For a due tick, the pure core performs:

1. **Production:** for every market and listing in content/listing order,
   add `production_per_tick` with explicitly defined saturating or checked
   arithmetic.
2. **Consumption:** for every listing in the same order, subtract
   `consumption_per_tick`, saturating at zero. Unmet demand is lost.
3. **Hauler transfers:** complete economic transfers for haulers docked at
   their planned market, in ascending hauler index order. Travelling
   haulers do nothing. Dock/undock notifications have already updated the
   phase; they do not cause a second route decision in this phase.
4. **Price recompute:** for every listed pair in market/listing order,
   calculate the stock-relative base price with the existing slew rule,
   then calculate and cache the buy/sell quotes using the market spread
   multiplier. Apply the commodity hard clamps to quotes as well as the
   base price. Do not reprice after an individual trade.
5. **External events:** apply the events recorded for this substep in
   `(step_count, sequence)` order. This includes player trades, scan
   discovery bonuses, and mining cargo events. A discovery bonus therefore
   affects production on the following economy tick, not the price just
   recomputed.
6. Increment `EconomyState.tick` exactly once.

For a non-due substep, external events are applied in the same recorded
order using the currently cached quotes. Consequently, a player trade at
a due boundary uses the newly recomputed quotes; a trade between ticks
uses the last tick's quotes. Both cases are deterministic and neither
causes per-trade repricing.

The capped ledger is not the replay journal. Replay requires the separate
resolved event log (or an equivalent complete input/event record), including
events that have fallen out of the 200-entry HUD ledger.

## 3. Market quotes and atomic player trading

The UI, route solver, player, and NPCs must all use the same cached quote
functions. For the base cached price `p` and effective spread `s`:

```text
buy_price  = round(p * (1 + s / 2))
sell_price = round(p * (1 - s / 2))
```

Use the market's `spread_multiplier`; relay markets use 1.4. Keep all
money values as integers and apply hard price bounds without allowing a
rounded quote to invert the buy/sell ordering.

A player trade is accepted only while the player's authoritative
attachment identifies a market station. The transaction preflights the
market listing, commodity, direction, quantity, wallet, hold tonne
capacity, stock, and any demand/listing restriction before mutation. A
valid request may be partially filled when stock or hold space limits it;
the UI reports the actual quantity. Invalid or unfundable requests change
nothing. On success, wallet, hold, market stock, and the ledger entry commit
as one state transition. Stations do not require a cash balance in v0.3;
the player's wallet and the hauler's purse still do.

Cargo capacity is `sum(units * bulk_t) <= capacity_t`, not a hard-coded 20 t.
Zero cargo entries are removed. The hold uses ordered commodity IDs and
integer units. A purchase or sale never changes physics body mass implicitly;
any future mass/cargo coupling belongs to the mining/physics contract and
must not be introduced as a side effect of a market click.

## 4. NPC haulers and trade routes

### 4.1 Spawning and flight

Spawn the six planet stations and two relay stations in fixed content
order, followed by the configured haulers in fixed order (eight is the
initial tuning). Stable market, hauler, and body identities must survive
save/load. Each hauler is an ordinary physics `Body` with a 12 t initial
hold and a 2,000-credit purse, both content-tunable.

A hauler follows:

```text
Idle -> ToOrigin -> Docked/Loading -> ToDestination
      -> Docked/Unloading -> Idle/ToOrigin
```

Route decisions occur only at an economy tick while docked, or in response
to an authoritative dock/undock event. Between those decisions, guidance
uses live barycentric f64 state and the shared docking-nav braking curve.
Capture and release use the same gates, dwell, residual attachment pose,
and undock velocity as the player. There is no kinematic ghost or
teleportation path.

If a destination body is removed in a future destruction system, the
hauler re-plans at the next docked tick. No destruction system is required
for the initial economy.

### 4.2 Route evaluation

At a docked decision, enumerate all ordered market pairs and listed
commodities from the current market. Use cached public quotes and static
content orbital separation:

```text
margin = destination.sell_price
       - origin.buy_price
       - route_cost(static_separation)
```

`route_cost` is the parent brief's `30 + 2 credits per 1e8 m` term. Live
positions may be used only for a UI travel-time estimate; they never gate
route selection or an economic transfer. For v0.3, treat route cost as a
per-unit charge settled on delivery so the published margin is the expected
per-unit profit. If content later chooses per-trip billing, route selection
must instead use total trip profit; the two accounting models must not be
mixed implicitly.

Select the highest-margin route with `margin >= MIN_MARGIN` (20 credits by
default). Non-positive routes are never offered. Exact ties use lower
destination market index, then lower commodity ID. If the top two margins
are within 5 credits, make one draw from the dedicated economy RNG among
the candidates within 5 credits of the top margin, in fixed candidate order.
Process haulers in ascending index order so RNG consumption is reproducible.
Haulers never use scan records or hidden resource truth.

The selected hauler buys at the origin quote, limited by available stock,
hold tonnes, and purse; it sells at the destination quote. Its purchase and
sale use the same atomic stock/ledger primitives as the player, with the
hauler purse replacing the player wallet. Station solvency is not a gate.
If no route qualifies, the hauler remains docked and re-evaluates next
tick. A shortage can therefore attract traffic, but travel time and the
fixed tick order remain visible to the player.

## 5. Player trading UI

Build a pure `EconomyUiModel` from economy state, content, the currently
docked market, and (for display only) live physics positions. The Bevy
adapter formats that model; it does not decide trades.

While docked, show:

- each listed commodity's name, buy/sell quotes, stock, target, producer /
  consumer flag, and trend from the previous tick;
- wallet credits and hold tonnes used/capacity, with cargo unit values at
  current quotes;
- quantity choices 1 / 5 / 10 / max and buy/sell actions;
- the top five positive-margin routes from this market, destination quote,
  static-margin basis, and live travel-time estimate;
- the last five ledger entries and a “stock after purchase”/next-tick
  warning where useful.

The route list is a planning aid and can prefill a buy intent at the current
market; it does not automatically fly or execute a trade. Scan-derived
producer estimates and uncertainty bands appear only when the corresponding
scan record permits them; otherwise the row says “unsurveyed.”

Undocked input produces “Dock to trade,” never a silent no-op. A station
without a market profile has no trading panel. Keyboard/mouse operation is
the initial path, but focus order and activation semantics must be suitable
for later gamepad navigation.

## 6. Price discovery through scanning and mining

### 6.1 Scan boundary

Use the scanning runtime's `Detect -> Survey -> Detailed` records as the
knowledge authority. The economy adapter maps resource IDs to commodity IDs
through content data. It exposes estimates/uncertainty to the market UI but
never exposes hidden profile truth directly.

The parent brief's `ScanReport { richness, confidence }` is retained only as
an economy-facing DTO. At scan completion, the scanning layer deterministically
derives the economy-relevant report or eligibility flag from the profile and
saved record. It may use hidden truth inside that derivation, but raw profile
truth is not serialized and is not read by economy tick code. No RNG is drawn
at scan completion; repeated scans do not randomly increase confidence.
Survey/Detailed stage and saved quality determine the reported estimate and
uncertainty band. This reconciles the economy brief with
`scanning-runtime.md`'s no-random-scan-completion rule.

For the parent economy's discovery rule, a qualifying first report
(`confidence >= 0.5` and `richness >= 0.7`, or the scanning layer's
equivalent deterministic eligibility flag) emits `ScanDiscovery`. The
adapter chooses the nearest market using static content orbital separation,
with lowest market index as the tie-break, and records that market ID in the
event. It does not choose a market from live positions during the economy
tick.

### 6.2 One bounded price effect

The first qualifying discovery grants the nearest market a permanent
`+2 units/tick` production for that commodity. A `BTreeSet` keyed by
`(market, commodity)` makes the bonus idempotent; re-scans and repeated
reports grant nothing. The bonus is applied as an external event at step 5
of the tick and begins affecting production on the next tick. The claimed
set is economy snapshot state because it is a payout/consumption marker,
not merely derived scan knowledge.

Mining never directly changes a market's production rate. A future mining
adapter emits cargo into the same checked hold transaction; selling that
cargo later changes market stock through the ordinary sale event. Scanning
and mining must not introduce a second price formula or a direct stock
cheat. Until those producers exist, economy tests can inject synthetic
scan/mining events without blocking the core economy.

## 7. Determinism and snapshots

### 7.1 Determinism contract

The authoritative result is a pure function of:

```text
(content version/digest, economy seed, initial state,
executed fixed-substep count, resolved ordered event sequence)
```

Same binary, target triple, feature set, and inputs must produce identical
stocks, quotes, wallet, hold, hauler state, and RNG state. Cross-platform
bitwise equality is not claimed. Use fixed-order iteration, integer money,
and the existing fixed-order f64 price calculation. Do not use `HashMap`
iteration, `thread_rng`, wall-clock timers, render transforms, or parallel
reductions in the tick.

The economy RNG is seeded separately from system seed 42 (the parent brief
uses 1337), is non-zero, and is serialized. Its permitted draws are hauler
near-tie selection and explicitly recorded future mining jitter, in fixed
order. Scan completion uses scanning's deterministic derivation, not an
economy RNG roll. If mining uses a separate domain-separated integer stream,
prefer that over making scan or route behavior depend on mining draw order.

### 7.2 Snapshot sections and load policy

Register a versioned `economy` `SnapshotSection` containing at least:

- content version/digest and economy seed identity;
- tick, RNG state, market stocks and all cached quote arrays;
- wallet, hold, and the presentation ledger if HUD continuity is desired;
- every hauler's phase, route/cargo/purse and stable body mapping;
- `discovery_claimed` and any pending events that have not yet been
  committed.

Scanning and mining remain separate versioned sections. Physics attachments
remain in `PhysicsWorld`; render `DockState`, transforms, frame origin, and
HUD animation are rebuilt and are never authoritative snapshot state.
Content version mismatch, malformed state, invalid IDs, or a zero RNG state
is a typed error. A missing optional section may use an explicit default
only for a documented pre-feature save; a present corrupt/newer section is
never silently treated as empty.

Capture only after the completed substep's physics, docking, and economy
events have committed, with no unconsumed thrust. On load, decode and
validate all sections into staging state, then swap physics, economy,
scanning, mining, and simulation configuration together. A failed load must
leave the prior live state untouched. Rebuild market/body mappings in fixed
content order and verify saved body IDs rather than relying on vector
positions after merges/removals.

Replay loads the snapshot and re-applies the resolved event log at the
recorded substeps. It must include player trades, scan discoveries, mining
cargo events, and any external dock/attachment events needed to reproduce
hauler transfers. Snapshot the economy at a boundary; do not save halfway
through a tick or duplicate an event on resume.

## 8. Proposed module layout

The existing demo `economy.rs` is the starting point for the pure core. Move
or extract that implementation into one generic module rather than keeping
two divergent economy implementations:

```text
crates/stellar-engine/src/economy/
    mod.rs       public exports; no Bevy or demo-content dependency
    state.rs     EconomyState, MarketState, HaulerState, events and IDs
    tick.rs      fixed five-phase tick, production, consumption and pricing
    trade.rs     cached quotes, atomic transfers, route margins and selection

crates/stellar-demo/src/economy/
    mod.rs       EconomyRuntime resource/plugin and public adapter exports
    content.rs   TOML loading, validation, string-to-u32 interning
    runtime.rs   fixed-substep scheduler and event journal adapter
    haulers.rs   body spawning, guidance and authoritative docking adapter
    ui.rs        pure EconomyUiModel plus thin Bevy presentation
    scan.rs      ScanRecord/ScanReport to EconomyEvent adapter
    snapshot.rs  economy SnapshotSection codec and staged validation

crates/stellar-demo/src/main.rs
    fixed-substep economy call; no frame-sized economy mutation
crates/stellar-demo/src/save.rs
    thread every runtime section through all save/load paths
crates/stellar-demo/assets/economy/
    commodities.toml, markets.toml, economy.toml
```

If avoiding a core move is important for the first increment, the same
split can temporarily live under `stellar-demo/src/economy/`; the boundary
and tests must remain pure and Bevy-free. The engine crate must not acquire
demo TOML types, and the demo must not maintain a second pricing/tick
implementation.

## 9. Acceptance tests

### Pure engine/core tests

- `price_at_target_equals_base`, `empty_shelf_prices_high`,
  `glut_prices_low`, `buy_sell_spread`, and relay spread multiplier.
- `tick_phases_are_ordered`: production/consumption for all listings,
  hauler transfers, price recompute, then events match a hand-computed
  fixture; include a same-tick player/hauler interaction.
- `trade_atomicity`: insufficient funds, stock, demand/listing, or hold
  space leaves stock, wallet, hold, and ledger unchanged; valid partial
  fills update every authoritative field exactly once.
- `cached_quotes_between_ticks`: trades do not reprice immediately, while
  the next tick reflects depleted/increased stock.
- `route_margin_uses_static_separation`: changing live positions does not
  change route choice; margin threshold and top-five ordering are stable.
- `route_ties_and_near_ties_are_reproducible`: exact tie keys, fixed RNG
  draw order, and identical states after replay.
- `hauler_clears_shortage`: scripted shortage plus a docked hauler recovers
  stock and settles purse/cargo/route cost consistently.
- `scan_discovery_is_once_only`: qualifying report grants +2 production to
  the recorded nearest market once; re-scan and mining do not grant it.
- `mining_does_not_change_production`: cargo event affects hold only until
  an ordinary sale changes stock.
- `tick_determinism` and `replay_determinism`: 1,000 ticks from seed, with
  events, run twice and once through save/load mid-run; compare all
  authoritative fields and RNG state exactly.
- `warp_independence`: 1,200 substeps in one batch versus two batches of
  600 produce identical state; pause and different frame partitioning do
  not alter the fixed-step result.

### Demo integration and snapshot tests

- `content_validation`: duplicate IDs, unknown commodity, no producer, no
  consumer, invalid rates/ranges, invalid relay/market references, and
  content-version mismatch are rejected loudly.
- `all_save_paths_include_economy`: quicksave, manual slots, dock autosave,
  and autosave ring all include economy and related sections.
- `snapshot_roundtrip_bitwise`: save while docked, with a hauler in transit,
  partial cargo, discovery claims, and pending/recent events; load and
  continue for 1,000 fixed substeps with exact equality.
- `failed_load_is_atomic`: corrupt, newer, missing-target, or mismatched
  content leaves physics and every gameplay section unchanged.
- `stable_ids_across_save`: stations and haulers retain their BodyIds and
  market/hauler mappings after load.
- `scan_event_replay`: scan completion, discovery bonus, repeated scan, and
  mining cargo events reproduce exactly without scan-time RNG.
- `same_substeps_different_frame_partition_match`: render/HUD calls do not
  affect authoritative state; a two-process replay compares checkpoints.

### UI and visual acceptance

Pure UI-model tests cover undocked “Dock to trade,” listed versus unlisted
commodities, quantity/partial-fill feedback, route ordering, wallet/hold
formatting, and scan uncertainty/“unsurveyed” states. A vision-verified
screenshot shows the player docked at Veyra station with the market panel
open, a partially filled hold, wallet, routes, and recent trades. A second
scene shows a hauler visibly travelling or docked so price changes have an
explainable supply loop.

Minimum post-implementation commands:

```text
cargo test -p stellar-engine economy
cargo test -p stellar-demo economy
cargo test -p stellar-engine snapshot
```

Run the fixed event script in two processes as well as in-process. No tests
are run by this documentation-only task.

## 10. Implementation order and dependencies

1. Extract/extend the pure core and content validation; add cached buy/sell
   quotes and the five-phase tick.
2. Generalize station/market and authoritative docking registries; make
   player and NPC capture share that path.
3. Add the fixed-substep scheduler, resolved event journal, and atomic
   player trade transaction/UI.
4. Add hauler state, route selection, spawning, guidance, and docking.
5. Add the scan/mining event adapters and the one-time discovery bonus.
6. Thread all snapshot sections through every save/load path and complete
   replay, warp, failure-atomicity, and visual acceptance tests.

The scanning and mining producers remain separate dependencies. Their
existence is not required to test the economy with synthetic resolved
events, but no runtime should claim end-to-end scanning/mining integration
until those adapters are present.
