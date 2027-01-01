# Economy: Trade, Money, Cargo — Research Brief / Specification

- **Status:** Research brief / specification. No engine code.
- **Scope:** A small, data-driven trade/money/cargo economy for the pocket
  binary system (6 planets + stations), sized for **v0.3–v0.4** only.
  No factions, no inflation, no multi-system trade, no stock market.
- **Inputs read:** `requirements.md` (Economy: trade, money, cargo;
  Mining / resources; Exploration / scanning; Ability to add content
  without engineering), `docs/PLAN-v0.2.md` (§2.2 docking, §2.4
  deterministic save/load, §5 stable contracts), `docs/demo-system.md`
  (planet identities, scales, belt placement), `docs/research/determinism.md`,
  `docs/research/docking-nav.md`, `crates/stellar-demo/src/system.rs`
  (`PLANETS`, seed-42 xorshift), `crates/stellar-demo/src/station.rs`
  (`StationSpec`/`build_station_orbit`), `crates/stellar-engine/src/snapshot.rs`
  (`SnapshotSection` registry).

## 0. Decisions (read this first)

1. **Trade happens only at stations.** Landing on planets is deferred
   (v0.2 §1), so a planet's economy is traded through its orbiting
   station, built with the existing `StationSpec`. Planets are
   *production profiles*; stations are *markets*. This is what makes the
   economy shippable in v0.3 without a surface.
2. **8 markets, not 6:** one station per planet (6) + 2 free stations
   (belt relay, outer relay — §2). The relay count is a content knob.
3. **Price is a function of stock vs. target stock, nothing else.**
   One formula (§5), recomputed on a fixed economy tick. No demand
   curves, no AI pricing, no market "moods" in v0.3–v0.4.
4. **Money is integer credits (`u64`).** No f64 money anywhere. Prices
   are computed in f64 in a fixed order and rounded once, by a stated
   rule (§5.3). This keeps wallets and ledgers exact.
5. **The economy is a deterministic function of (seed, tick count,
   recorded external events).** Fixed tick cadence tied to physics
   `step_count`, never to wall clock or frame rate. Warp changes how
   many ticks run per frame, never which ticks run (§8).
6. **NPC haulers are the supply loop, not decoration.** They buy low,
   sell high, and their trades move the same stocks the player sees.
   Without them the economy is a static price table with a buy button.
7. **Mining and scanning feed the economy through one interface
   (§9), not through shared code.** Neither exists yet; this brief
   specifies the data contract only. Do not block v0.3 on them.

## 1. Non-goals (v0.3–v0.4)

| Deferred | Trigger to revisit |
|---|---|
| Factions / relationships / station reputation affecting prices | Quests & dialogue work |
| Inflation, monetary policy, multiple currencies | Second system / interstellar travel |
| Planetary landing trade (buying on the surface) | Landing + EVA (v0.3+ plan) |
| Cargo insurance, loss on ship destruction, jettison/salvage | Ship destruction (v0.3 deferral) |
| Refining / crafting (ore → metal → alloys as player actions) | v0.4 stretch, if time |
| Fuel consumption by distance | A fuel model; v0.3 uses a flat route cost (§7) |
| Black markets / illegal goods | Factions |
| Perishables, spoilage, temperature-sensitive cargo | Surface/climate work |

## 2. World model: nodes, profiles, commodities

### 2.1 Nodes

A **market** is a dockable station. Each market has a stable string id
(`"veyra-station"`, …), a `BodyId` once spawned, a position derived
from its `StationSpec`, and a profile (§2.2).

| Market | Host | Role |
|---|---|---|
| `veyra-station` | Station Veyra, 3.2 R above Veyra | Inner food/water hub; first market the player meets |
| `ondine-station` | Station Ondine, 3.2 R above Ondine | Food surplus, fuel refinery |
| `corvina-station` | Station Corvina, 3.5 R above Corvina | Gas-giant processing: refined fuel, helium, tech |
| `thalia-station` | Station Thalia, 3.5 R above Thalia | Ice/water processing, cryo goods |
| `kestrel-station` | Station Kestrel, 3.2 R above Kestrel | Desert refining: metals, alloys, spares |
| `sirocco-station` | Station Sirocco, 3.2 R above Sirocco | Outer cold world: exotic ice, rare isotopes |
| `belt-relay` | Free station at 4.4e8 m (Ondine–Corvina belt) | Raw ore / ice relay; no planet profile |
| `outer-relay` | Free station at 7.9e8 m (Kestrel–Sirocco gap) | Sparse relay; high spreads, small stocks |

Station bodies use `build_station_orbit` exactly as v0.2; free stations
are the same builder with a synthetic parent orbit or a direct
`keplerian_to_state` placement about the barycentre — content decision
for the implementer, physics-neutral. All 8 stations spawn in fixed
content order so `BodyId`s are stable across save/load (PLAN-v0.2 §2.4).

### 2.2 Planet profiles (producer / consumer)

Profiles are content (`markets.toml`, §4), not code. The seed data below
is the *initial* tuning, derived from `docs/demo-system.md` planet
identities. `prod` = units/tick added to stock; `cons` = units/tick
removed (local use). A commodity with `prod > 0` is a **producer**
listing; `cons > 0` is a **consumer** listing; both may hold. Markets
with neither do not list the commodity at all (no "—" rows).

| Commodity (id, bulk) | Veyra | Ondine | Corvina | Thalia | Kestrel | Sirocco | Belts |
|---|---|---|---|---|---|---|---|
| Food (`food`, 1 t) | prod 14 | prod 10 | cons 8 | cons 6 | cons 5 | cons 4 | — |
| Water (`water`, 1 t) | prod 10 | cons 4 | cons 10 | prod 12 | cons 8 | prod 8 | cons 2 |
| Fuel (`fuel`, 1 t) | cons 6 | prod 8 | prod 14 | cons 5 | cons 6 | cons 4 | cons 4 |
| Raw ore (`ore`, 2 t) | cons 6 | cons 6 | — | cons 4 | cons 10 | cons 4 | prod 12 |
| Refined metal (`metal`, 2 t) | cons 4 | cons 4 | cons 6 | cons 4 | prod 12 | cons 5 | — |
| Alloys (`alloys`, 2 t) | cons 3 | cons 3 | prod 6 | cons 3 | prod 8 | cons 4 | — |
| Electronics (`tech`, 0.5 t) | cons 3 | cons 2 | prod 8 | cons 3 | cons 4 | cons 3 | — |
| Medicine (`meds`, 0.5 t) | prod 4 | cons 3 | cons 4 | cons 3 | cons 3 | cons 3 | — |
| Ice (`ice`, 1 t) | — | cons 4 | cons 6 | prod 10 | cons 6 | prod 10 | prod 8 |
| Exotic isotopes (`exotic`, 0.5 t) | — | — | cons 2 | cons 2 | — | prod 5 | cons 2 |

Notes:

- Every commodity has ≥ 1 producer and ≥ 1 consumer system-wide; this
  is a load-time validation rule (§4.3), not a hope.
- Inner worlds grow food, outer worlds grow ice; the belt produces ore
  and ice. The intended loop: **ore/ice in → fuel/metal out → food/tech
  back**. If a proposed profile breaks that loop, the tuning is wrong.
- Relays (`belt-relay`, `outer-relay`) copy the "Belts" column with
  halved rates and a `spread_multiplier` of 1.4 (§5.4) — thin markets
  should *feel* thin.

### 2.3 Commodities

Ten commodities is the v0.3 ceiling. Adding one is a data edit
(`commodities.toml`) plus one profile row — no code. Each commodity:

```toml
id = "food"
name = "Rations"
base_price = 42          # credits, at stock == target
bulk_t = 1.0             # tonnes per unit; hold capacity is in tonnes
min_price = 12
max_price = 160
```

`base_price` is the price when the market is exactly at its target
stock (§5). `min_price`/`max_price` are hard clamps — a market never
quotes outside them, however empty or glutted. Values above are
starting points for playtesting, not economics.

## 3. Cargo holds and money

### 3.1 Holds

- Capacity is **tonnes**, checked as `Σ(units × bulk_t) ≤ capacity_t`.
  The demo ship starts at **20 t**. Upgrades (40 t / 80 t) are a
  v0.4 shop row, not a v0.3 system; the data model must not hard-code 20.
- Cargo is `BTreeMap<CommodityId, u32>` — ordered, serialisable, no
  iteration-order nondeterminism (determinism.md §3). Zero entries are
  removed on the spot; a hold never stores `0`.
- Transfers happen **only while docked** (attachment state from
  PLAN-v0.2 §2.2), one commodity at a time, validated atomically:
  insufficient funds, insufficient hold space, insufficient stock, and
  insufficient demand are all rejected *before* any state changes.
- Partial fills are allowed (buy 7 of 10 requested if 7 fit) and the
  UI reports the actual quantity. No all-or-nothing surprises.
- No stacking, quality, or condition. Cargo is fungible units.

### 3.2 Wallet and currency

- One currency: **credits**, `u64`, displayed with thousands separators.
- Player starts with **5 000 credits** (content knob). No loans, no
  debt, no interest.
- A purchase/sale is one atomic state change: wallet, hold, and market
  stock move together, and the transaction is recorded in an
  append-only ledger (`tick`, market, commodity, units, unit price,
  direction) kept in `EconomyState` for the HUD's "recent trades" and
  for replay (§8.3). The ledger is capped (last 200 entries) — it is
  presentation, not authority.
- Station balances are **not simulated in v0.3**: stations buy and sell
  at unlimited credit. Track a diagnostic `station_cashflow` counter if
  wanted for tuning, but never gate a trade on it. A solvency model is
  a v0.5+ idea and would need factions to be interesting.

## 4. Data-driven content (no engineering to add content)

Following `docs/demo-system.md` ("system definition should live as data")
and `requirements.md` ("ability to add game content without engineering"):

```
crates/stellar-demo/assets/economy/
  commodities.toml   # §2.3
  markets.toml       # §2.2 profiles, station specs, relay placements
  economy.toml       # tuning: tick length, price gain, spread, hauler count
```

Rules:

1. **Serde structs in the demo crate** (`economy_content.rs`), loaded at
   startup; no economy data in `stellar-engine` or `stellar-physics`.
   The engine gets a pure, generic tick function over interned ids
   (§6); the demo owns the tables and the string→id interning.
2. **Ids are strings in files, `u32` in state.** Interning happens once
   at load, in file order. `EconomyState` stores only `Vec`s indexed by
   `u32`; it never hashes a string at tick time.
3. **Load-time validation fails loudly** (build-time assert style, as in
   `station.rs`): unknown commodity id in a profile; commodity with no
   producer or no consumer; `min_price ≥ max_price`; negative rates;
   duplicate market/commodity ids; a market listing a commodity with
   `prod = cons = 0`. A bad TOML is a content bug, surfaced at startup,
   never silently patched.
4. **Version the content**: `economy.toml` carries `content_version`;
   snapshots record it (PLAN-v0.2 §2.4) so a save from old content is
   rejected rather than mispriced.

## 5. Price discovery

### 5.1 The model: stock vs. target

Each market lists each commodity with a **target stock** (units) derived
from its profile:

```
target = max( 20, 4 * (prod + cons) )       # units; content-tunable
```

so a market with prod 14 + cons 8 targets 88 units. Stock is the only
state prices depend on. Price moves smoothly as stock drifts from
target: empty shelf ⇒ high price, glut ⇒ low price. This is the
standard stock-relative scheme used by the X-series and Elite-style
markets [1][2][3]; it is simple, explainable to the player ("the price
is high because there's almost none left"), and it needs no demand
forecasting.

### 5.2 Formula

Recomputed for every (market, commodity) at every economy tick (§8),
in this exact order:

```
ratio    = stock / target                       # f64
if ratio < 1:  dev = (1 - ratio)                # shortage, 0..1
else:          dev = -(ratio - 1) / 2           # surplus, -0.5..0
price_raw = base_price * (1 + PRICE_GAIN * dev) # PRICE_GAIN = 0.9
price     = clamp(price_raw, min_price, max_price)
```

`PRICE_GAIN = 0.9`: an empty shelf prices at `1.9× base` (then clamped
by `max_price`); double stock prices at `0.55× base`. The asymmetric
surplus divisor (2) makes gluts cheaper to clear than shortages are to
exploit — buying everything a market has and reselling is the core
loop, and it should pay, but not infinitely.

**Worked example.** Veyra food: base 42, prod 14, cons 8 ⇒ target 88.
Stock 44 (ratio 0.5) ⇒ `dev = 0.5` ⇒ price `42 × 1.45 = 60.9 → 61`.
Stock 176 (ratio 2.0) ⇒ `dev = -0.5` ⇒ price `42 × 0.55 = 23.1 → 23`.

### 5.3 Rounding (determinism rule for prices)

Prices are `u64` credits. `price_raw` is rounded **half away from
zero** (`f64::round`), then clamped. No other rounding anywhere in the
economy: production/consumption are integer units, stock is integer.
The only f64 in the whole tick is this formula and the §9 scan
confidence; both are evaluated in a fixed `(market, commodity)` order
with no transcendentals, so the same binary reproduces the same bits
(determinism.md §1, §4).

### 5.4 Buy/sell spread

Buying from a market costs `buy_price`; selling to it pays
`sell_price`:

```
buy_price  = round(price * (1 + SPREAD / 2))
sell_price = round(price * (1 - SPREAD / 2))
```

`SPREAD = 0.10` by default (5% each side), multiplied by the market's
`spread_multiplier` (1.4 for relays). The spread is what makes
same-market round-tripping a guaranteed loss and forces the player to
travel. Both prices are recomputed at tick time and cached in state;
trades between ticks use the cached prices (see §8.4).

### 5.5 Damping

Raw prices can oscillate if production overshoots after a shortage.
Mitigation, in order: (1) the surplus divisor in §5.2; (2) a price
slew limit — `|new_price − old_price| ≤ 25%` per tick — applied
*before* clamping; (3) if oscillation persists in playtests, add a
first-order filter (`price = 0.7·new + 0.3·old`) as a tuning flag, not
as a second price model. Do not add a demand-forecast term.

## 6. Economy tick

### 6.1 State

```rust
struct EconomyState {
    tick: u64,                       // economy ticks elapsed
    rng_state: u64,                  // xorshift64*, §8.2
    markets: Vec<MarketState>,       // file order
    hold: BTreeMap<u32, u32>,        // player cargo
    wallet: u64,
    ledger: VecDeque<Transaction>,   // last 200, presentation
    haulers: Vec<HaulerState>,       // §10
}

struct MarketState {
    stocks: Vec<u32>,                // indexed by commodity id
    prices: Vec<u64>,                // cached, from §5
}
```

All `Vec`s are indexed by interned ids in load order. There is no
`HashMap`/`HashSet` anywhere in tick, price, or trade code.

### 6.2 Tick order (fixed, every tick)

1. **Production**: `stock += prod` for every producer listing.
2. **Consumption**: `stock = stock.saturating_sub(cons)` for every
   consumer listing. Stock never goes negative; unmet demand is simply
   lost (and shows up as a shortage price next tick).
3. **Hauler decisions & transfers** (§10): haulers docked at a market
   complete their planned buy/sell; haulers in transit do nothing.
4. **Price recompute** (§5) for every listed (market, commodity), in
   file order, with the slew limit.
5. **Event injection**: external events recorded for this tick
   (player trades happen *between* ticks, §8.4; scan/mining effects
   §9 arrive as events) are applied in recorded order.

Steps 1–4 are pure functions of state + content. Step 5 is the only
input; it is recorded, so replays reproduce it (§8.3).

### 6.3 Cadence

One economy tick per **600 sim-seconds** (10 sim-minutes), counted in
physics `step_count` (demo `SUBSTEP = 1.0 s` ⇒ every 600 substeps).
Planet years are 2.9–15 h (demo-system.md), so an inner year sees
~17–47 ticks — enough for a shortage to build and clear across a
voyage, not so many that prices flicker. `economy.toml` may tune
600 → 300/900, but the tick must always be an integer number of
substeps, applied at substep boundaries (PLAN-v0.2 §2.4 snapshot rule).

### 6.4 Where the tick lives

A pure `fn economy_tick(state, content, events)` in `stellar-engine`
(no Bevy, no I/O, no demo types — interned `u32` ids only), called by
the demo from its substep loop. This mirrors `stellar-physics`
purity: headless unit tests can run 10 000 ticks in milliseconds,
which is exactly how the acceptance tests in §12 work.

## 7. Hauling routes

- A **route** is `(from_market, to_market, commodity)`. There is no
  route table in content: all 8×7 = 56 pairs × 10 commodities are
  evaluated, and only profitable ones matter. With 80 (market,
  commodity) listings this is trivial arithmetic per tick.
- **Margin** of a route at tick `t`:

  ```
  margin = dest.sell_price - origin.buy_price - ROUTE_COST
  ROUTE_COST = 30 credits + 2 credits per 1e8 m of orbital separation
  ```

  Orbital separation uses the two planets' semi-major axes (static
  content data), *not* live positions — live positions make margin a
  function of orbital phase, which would make hauler decisions jitter
  and break replay readability. Live travel time is shown in the UI
  as an estimate from current `PhysicsWorld` positions; it never
  gates a trade. `ROUTE_COST` is the v0.3 substitute for fuel (§1);
  when a fuel model lands, this term becomes `fuel_price × Δv` and
  nothing else changes.
- **Route UI**: while docked, the market panel lists the top 5 routes
  *from this market* by margin with dest price, travel estimate, and
  "buy X" affordance. Routes with `margin ≤ 0` are not listed.

## 8. Determinism

### 8.1 The rule

> **The economy is a pure function of `(content_version, seed, initial
> state, tick count, recorded external events)`. Same binary, same
> target triple, same inputs ⇒ bitwise-identical stocks, prices,
> wallet, and hold. Wall clock, frame rate, and warp never enter the
> computation.**

This is the economy analogue of determinism.md §0: bitwise on the
same binary/target, tolerance only across platforms — and the economy
is *easier* than physics here because almost everything is integer.

### 8.2 RNG

One xorshift64* stream (same construction as `system.rs`), state held
in `EconomyState.rng_state`, seeded from a dedicated content seed
(`ECONOMY_SEED = 1337`, separate from the system seed 42 so economy
content does not perturb system generation). Used only for: hauler
tie-breaking (§10.3) and scan/mining jitter (§9). Zero state is
illegal and rejected on load. Draws happen only inside `economy_tick`
and in recorded event handlers, in fixed order — never from
`thread_rng`, never in a render system.

### 8.3 Events and replay

Player trades are **external events** stamped with the current
`tick`. A snapshot section named `economy` (via the existing
`SnapshotSection` registry, PLAN-v0.2 §2.4) serialises the whole
`EconomyState` including `rng_state` and `tick`; the demo registers
it alongside physics. Replay = load snapshot, re-apply the recorded
event log at the recorded ticks, step the tick function — the
`replay_determinism` test (§12) asserts bitwise equality after 1000
ticks, mirroring the physics test.

### 8.4 Trades between ticks

A player trade applies immediately to stock/wallet/hold but prices
stay cached until the next tick. Consequence: a player can buy 100
units at one price in one docked session. This is **intended** — it
is the stock-depletion exploit valve: stock falls, next tick's price
rises, and the HUD shows the "stock after purchase" so the player
knows the next tick will bite. Do not "fix" this by repricing per
trade; per-trade repricing makes the tick pointless and the exploit
worse (price rises while you still hold the purchase button).

### 8.5 Warp

Warp multiplies substeps per frame; the tick fires when
`step_count % 600 == 0`. At warp 1000 the player simply sees ~1000
ticks pass between frames — prices move, haulers move, nothing is
skipped or double-counted. This is the economy's version of the
determinism.md §1 rule: count substeps explicitly, never derive
simulation cadence from `Time::delta_secs()`.

## 9. Mining and scanning feed prices (interface only)

Neither system exists (requirements.md, both unchecked). This section
specifies the **contract** so v0.3's economy can accept their data
without v0.3 building them. No mining/scan code is written now.

### 9.1 Scan data

Future scanner produces, per surveyed body:

```rust
struct ScanReport {
    body_id: BodyId,
    commodity: u32,        // interned id, e.g. ore / ice
    richness: f64,         // 0.0..=1.0, hidden truth in content
    confidence: f64,       // 0.0..=1.0, grows with repeated scans
    surveyed_tick: u64,
}
```

`richness` is hidden content (seeded, like system generation) until a
scan raises `confidence`. The market UI shows *estimated* producer
rates with an uncertainty band (±30% at confidence 0, shrinking to
±5% at confidence 1) — scanning is how the player earns better
information, not just cargo. Unscanned bodies show "unsurveyed".

### 9.2 Mining yields

Mining (future) converts a scanned body into cargo units at a yield
rate proportional to `richness`, drawn from the economy RNG stream
(§8.2) so yield is replayable. Mined cargo enters the hold exactly
like purchased cargo (§3.1) and can be sold at any market that lists
the commodity as a consumer. **Mining never directly changes a
market's production rate** — it changes the player's hold, and the
player's sales change the market's stock. That indirection is what
keeps the price model single (§5).

### 9.3 Discovery bonus (the one price feedback)

When a body is first scanned with `confidence ≥ 0.5` and
`richness ≥ 0.7`, the nearest market gains a permanent `+2 units/tick`
production for that commodity (a "local source" note appears in the
market panel). Capped at one bonus per (market, commodity). This is
the only scan→price path, it is bounded, and it is an event (§8.2/§8.3)
so it replays. Rationale: a rich asteroid field *should* make its
neighbouring market cheaper, but the effect must be small enough that
scanning is a flavour/route-discovery tool, not an economy exploit.

## 10. NPC trade traffic

### 10.1 Hauler agents

- **Count:** 8 haulers, one per market, content-tunable
  (`hauler_count`). Each is an ordinary `Body` (so it collides, gravitates,
  and renders through the existing `BodyVisual` path) with a simple
  autopilot: target station → approach on the §5.4 braking curve →
  dock through the *same* attachment capture as the player → load/unload
  → depart. No second docking code path.
- **State machine:** `Idle → ToMarket → Docked → Loading → ToMarket …
  → Docked → Unloading → Idle`. Decisions happen **only at economy
  ticks** (while docked) or at dock/undock events. Between decisions a
  hauler just flies its current plan. This is what makes hauler
  behaviour deterministic and cheap: no per-frame decisions.
- **Route choice:** at a docked tick, evaluate all routes *from the
  current market* (§7); take the highest-margin route with
  `margin ≥ MIN_MARGIN` (20 credits). Load up to the hauler's hold
  (12 t) or available stock, whichever is smaller. If no route qualifies,
  stay docked and re-evaluate next tick. Haulers never use scan data
  (§9) — they trade on public prices only, so the player is not
  out-informed by NPCs.
- **Effect on the economy:** hauler buys/sells go through the same
  stock/wallet-free transfer as player trades (haulers carry their own
  `u64` purse, seeded 2 000 credits, replenished by sales). This is the
  feedback loop: a shortage raises the price, which attracts haulers,
  which refills the stock, which lowers the price. If haulers cannot
  clear shortages in playtests, raise `hauler_count` or `MIN_MARGIN`
  tolerance — do not add a price cap hack.
- **Failure handling:** if a hauler's target station is destroyed or
  its `Body` removed (future destruction), the hauler re-plans to the
  nearest other market next tick. In v0.3–v0.4 nothing destroys
  stations, so this is a stub, not a system.

### 10.2 Why not kinematic ghosts

NPC haulers that teleport between markets would move prices without
being visible, which players experience as "prices moved for no
reason". Visible haulers with real travel times also *explain* price
lags: a shortage at Sirocco takes an orbital period to fix because
the hauler has to fly there. That lag is a feature.

### 10.3 Tie-breaking

If two routes have equal margin, pick the one with the lower
`(dest_market_index, commodity_id)` — deterministic, no RNG. RNG
(§8.2) is used only when the top margin is within 5 credits of the
second, to avoid every hauler herding onto one route. Draw order is
hauler index ascending.

## 11. HUD / UI (minimal)

Docked only (attachment state, as in PLAN-v0.2 §2.2):

- **Market panel:** per listed commodity: name, buy price, sell price,
  stock, target, producer/consumer flag, trend arrow vs. previous
  tick. Buy/sell buttons with quantity selector (1 / 5 / 10 / max).
- **Wallet + hold readout:** credits, hold tonnes used / capacity,
  cargo list with unit values at current market prices.
- **Route list:** top 5 routes from this market (§7).
- **Recent trades:** last 5 ledger entries.
- Input: keyboard/mouse in v0.3; the panel must be focus-navigable so
  gamepad support (deferred to v0.3 by PLAN-v0.2 §1) can attach later
  without a UI rewrite. No trade action is available undocked, and
  pressing buy undocked shows "Dock to trade", not a silent no-op.

## 12. Sizing: v0.3 vs v0.4, and acceptance tests

### v0.3 (core economy)

Content tables (§4), pure tick (§6), prices (§5), docked buy/sell,
hold, wallet, ledger, snapshot section, market/route HUD, 8 haulers
with full docking (reuse v0.2 attachment). Mining/scan: interface
only (§9). Estimated: one engine module (~600 lines incl. tests) +
one demo content module + TOML + HUD panel.

### v0.4 (traffic + information)

Hauler tuning against playtest data, scan/mining feed (§9) once those
systems land, hold upgrades, route planning aid (multi-hop margin
suggestion). No new price model.

### Headless acceptance tests (no Bevy, `cargo test -p stellar-engine`)

- `price_at_target_equals_base`: stock == target ⇒ price == base.
- `empty_shelf_prices_high`: stock 0 ⇒ price == clamped `max_price`
  (or `1.9× base` if below max); `glut_prices_low`: stock 2× target.
- `buy_sell_spread`: sell < buy, and `buy + sell = 2×price` within
  rounding; relay spread is 1.4× planet spread.
- `shortage_clears`: with production > consumption, a market emptied
  by scripted buys refills within 20 ticks and price returns within
  10% of base.
- `trade_atomicity`: buying more than stock/funds/space changes
  nothing (stock, wallet, hold all unchanged).
- `tick_determinism`: 1000 ticks from seed, run twice and once
  through save/load mid-run ⇒ bitwise identical stocks, prices,
  wallet, hold, `rng_state`.
- `warp_independence`: tick count depends only on `step_count`;
  simulating 1200 substeps in one batch vs. two batches of 600 gives
  identical state.
- `hauler_clears_shortage`: scripted shortage + one hauler ⇒ stock
  recovers and hauler purse grows by ≥ margin.
- `content_validation`: duplicate ids, unknown commodity, no-producer
  commodity each rejected at load.
- Screenshot: docked at Veyra station, market panel open, hold
  partially filled — vision-verified like other v0.2 scenes.

## 13. Risks and traps

1. **Price oscillation / herding.** All haulers on one route, or a
   shortage→price spike→overshoot cycle. Mitigations: §5.5 slew
   limit, §10.3 tie-break jitter, one hauler per market. Watch in
   playtests; tune `PRICE_GAIN` before adding filters.
2. **Empty-market death.** A consumer-only market with stock 0 and no
   haulers stays at `max_price` forever. `MIN_MARGIN` and hauler
   count are the levers; the belt relay exists partly to give ore/ice
   a short-haul path.
3. **Determinism traps (same as physics).** `HashMap` iteration,
   `thread_rng`, wall-clock cadence, f64 money, per-trade repricing.
   All are banned by §8; the `tick_determinism` test is the gate.
4. **Warp as a cheat.** At warp 1000 the player can watch 1000 ticks
   of hauler refills — that is honest simulation, not a cheat, but
   UI must show "economy fast-forwarding" when ticks/frame > 10 so
   the player does not think prices glitched.
5. **Content drift.** Profiles tuned in TOML but stations moved in
   `system.rs` leave a market floating over empty space. The demo
   test that builds stations from `markets.toml` must assert every
   market has a `Body` within its `StationSpec` orbit.
6. **Scope creep into factions.** "Make this market like me" is a
   quest/relationship system wearing an economy hat. §1 defers it.

## Sources

1. Egosoft, *X Rebirth* economy design (producer/consumer wares,
   simulated production and transport rather than top-down pricing):
   PC GamesN interview, 2013 —
   https://www.pcgamesn.com/interview-egosoft-how-x-rebirth-rebooting-space-genre
2. Elite Dangerous community analysis of commodity markets
   (supply/demand/resupply ticks, producer/consumer flags, stock and
   demand brackets): Frontier Forums, 2018–2020 —
   https://forums.frontier.co.uk/threads/commodity-markets-supply-demand-and-relationship-to-the-bgs.441646/
   and the market JSON schema —
   https://doc.elitedangereuse.fr/Station%20Services/
3. Stock-relative price model as used in small trading-game prototypes
   (deviation from target stock, buy/sell spread, pressure cap):
   Big Bang Smugglers, "Formulas & Numbers" —
   https://bigbangsmugglers.com/guide/economy-formulas/
4. Internal contracts: `docs/PLAN-v0.2.md` §2.2 (docking/attachment),
   §2.4 (snapshot determinism, `SnapshotSection`); `docs/research/determinism.md`
   (§2 ordered iteration, §3 hash-map trap, §6 seeded RNG);
   `docs/research/docking-nav.md` §5.4 (braking curve reused by haulers);
   `docs/demo-system.md` (planet identities, belt placement, scales).
