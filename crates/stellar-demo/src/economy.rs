//! Stock-vs-target economy core: pure Rust, with no Bevy or engine types.
//!
//! This module implements the small deterministic core described in
//! `docs/research/economy.md` §5–§6: commodity and market definitions,
//! producer/consumer rates, derived target stocks, stock-relative prices,
//! price slew limiting, and fixed-order economy ticks. Money, cargo,
//! haulers, events, and content loading are deliberately outside this
//! module.
//!
//! Commodity IDs are `u32` indices into [`Economy::commodities`], in content
//! order. Each [`MarketState`] has one stock and one cached price slot per
//! commodity; slots for commodities not listed by that market are zero and
//! are not meaningful quotes. Listing order is retained and is part of the
//! deterministic tick order.
//!
//! The module is not registered in `main.rs` yet. Its tests can therefore be
//! run standalone with:
//!
//! ```text
//! rustc --edition 2024 --test crates/stellar-demo/src/economy.rs -o /tmp/economy-tests
//! /tmp/economy-tests
//! ```

/// Interned commodity identifier. It is also the commodity's vector index.
pub type CommodityId = u32;

/// Multiplier applied to the stock deviation when discovering a price.
pub const PRICE_GAIN: f64 = 0.9;

/// Maximum fractional change from the previous cached price in one tick.
pub const PRICE_SLEW_LIMIT: f64 = 0.25;

/// Minimum target stock for a market listing, in commodity units.
pub const MIN_TARGET_STOCK: u32 = 20;

/// Static definition of a tradable commodity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commodity {
    /// Interned ID, equal to this commodity's index in `Economy::commodities`.
    pub id: CommodityId,
    /// Human-readable name for content/UI use.
    pub name: String,
    /// Credits at exactly target stock, before hard price clamps.
    pub base_price: u64,
    /// Hard lower price bound, in credits.
    pub min_price: u64,
    /// Hard upper price bound, in credits.
    pub max_price: u64,
}

impl Commodity {
    /// Construct a commodity definition.
    pub fn new(
        id: CommodityId,
        name: impl Into<String>,
        base_price: u64,
        min_price: u64,
        max_price: u64,
    ) -> Self {
        Self {
            id,
            name: name.into(),
            base_price,
            min_price,
            max_price,
        }
    }
}

/// A commodity listing at one market, including its local flow rates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarketListing {
    /// Commodity being listed.
    pub commodity_id: CommodityId,
    /// Units added to stock before consumption on each economy tick.
    pub production_per_tick: u32,
    /// Units removed from stock after production on each economy tick.
    pub consumption_per_tick: u32,
}

impl MarketListing {
    /// Construct a listing with the research brief's derived target stock.
    pub fn new(
        commodity_id: CommodityId,
        production_per_tick: u32,
        consumption_per_tick: u32,
    ) -> Self {
        Self {
            commodity_id,
            production_per_tick,
            consumption_per_tick,
        }
    }

    /// Target stock derived from this listing's production and consumption.
    pub fn target_stock(&self) -> u32 {
        target_stock(self.production_per_tick, self.consumption_per_tick)
    }
}

/// A station market and its ordered commodity listings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Market {
    /// Stable market identifier for content/UI use.
    pub id: String,
    /// Listings in deterministic content order.
    pub listings: Vec<MarketListing>,
}

impl Market {
    /// Construct a market with the supplied listing order.
    pub fn new(id: impl Into<String>, listings: Vec<MarketListing>) -> Self {
        Self {
            id: id.into(),
            listings,
        }
    }
}

/// Mutable state for one market.
///
/// Both vectors are indexed by [`CommodityId`]. Only slots referenced by
/// [`Market::listings`] are active; inactive slots contain zero.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarketState {
    /// Current stock in commodity units.
    pub stocks: Vec<u32>,
    /// Cached unit prices in credits, recomputed on economy ticks.
    pub prices: Vec<u64>,
}

/// Complete mutable state advanced by [`economy_tick`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EconomyState {
    /// Number of economy ticks elapsed.
    pub tick: u64,
    /// Market states in [`Market`] order.
    pub markets: Vec<MarketState>,
}

/// Static economy content plus its deterministic mutable state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Economy {
    /// Commodity definitions in interned ID order.
    pub commodities: Vec<Commodity>,
    /// Markets in deterministic content order.
    pub markets: Vec<Market>,
    /// Stocks, cached prices, and tick counter.
    pub state: EconomyState,
}

impl Economy {
    /// Build an economy with every listed stock at its target and every
    /// listed price at the target-stock price.
    ///
    /// # Panics
    ///
    /// Panics for invalid content: non-contiguous commodity IDs, an invalid
    /// price range, an unknown or duplicate listing commodity, or a listing
    /// with both rates equal to zero. These are content errors, not runtime
    /// simulation errors.
    pub fn new(commodities: Vec<Commodity>, markets: Vec<Market>) -> Self {
        validate_content(&commodities, &markets);

        let mut state = EconomyState {
            tick: 0,
            markets: Vec::with_capacity(markets.len()),
        };

        for market in &markets {
            let mut stocks = vec![0; commodities.len()];
            let mut prices = vec![0; commodities.len()];
            for listing in &market.listings {
                let index = listing.commodity_id as usize;
                let target = listing.target_stock();
                stocks[index] = target;
                prices[index] = price_at_stock(&commodities[index], target, target);
            }
            state.markets.push(MarketState { stocks, prices });
        }

        Self {
            commodities,
            markets,
            state,
        }
    }

    /// Advance one economy tick using the fixed production → consumption →
    /// price order. No wall clock, randomness, or external input is used.
    pub fn tick(&mut self) {
        economy_tick(&mut self.state, &self.commodities, &self.markets);
    }

    /// Return the current stock for a listed market/commodity pair.
    /// Returns `None` for an unknown market, unknown commodity, or a commodity
    /// that is not listed at that market.
    pub fn stock(&self, market_index: usize, commodity_id: CommodityId) -> Option<u32> {
        let market = self.markets.get(market_index)?;
        if !market
            .listings
            .iter()
            .any(|listing| listing.commodity_id == commodity_id)
        {
            return None;
        }
        self.state
            .markets
            .get(market_index)?
            .stocks
            .get(commodity_id as usize)
            .copied()
    }

    /// Return the cached price for a listed market/commodity pair.
    /// Returns `None` under the same conditions as [`Economy::stock`].
    pub fn price(&self, market_index: usize, commodity_id: CommodityId) -> Option<u64> {
        let market = self.markets.get(market_index)?;
        if !market
            .listings
            .iter()
            .any(|listing| listing.commodity_id == commodity_id)
        {
            return None;
        }
        self.state
            .markets
            .get(market_index)?
            .prices
            .get(commodity_id as usize)
            .copied()
    }
}

/// Derive target stock as `max(20, 4 * (production + consumption))`.
///
/// The calculation uses `u64` intermediates and saturates at `u32::MAX` so
/// extreme content rates cannot overflow the stock representation.
pub fn target_stock(production_per_tick: u32, consumption_per_tick: u32) -> u32 {
    let combined = u64::from(production_per_tick) + u64::from(consumption_per_tick);
    let target = combined.saturating_mul(4).max(u64::from(MIN_TARGET_STOCK));
    target.min(u64::from(u32::MAX)) as u32
}

/// Calculate the stock-relative price without slew limiting.
///
/// For `ratio = stock / target`, shortage deviation is `1 - ratio` and
/// surplus deviation is `-(ratio - 1) / 2`. The raw price is
/// `base_price * (1 + 0.9 * deviation)`, rounded half away from zero, then
/// clamped to the commodity's hard min/max prices. A zero target is treated
/// as one to keep this helper total; normal listings use [`target_stock`].
pub fn price_at_stock(commodity: &Commodity, stock: u32, target_stock: u32) -> u64 {
    round_and_clamp(raw_price(commodity, stock, target_stock), commodity)
}

/// Calculate the next cached price with the 25% per-tick slew limit.
///
/// The raw stock-relative price is slewed toward `previous_price` before
/// rounding and hard min/max clamping. Rounding is constrained to the
/// integer slew interval so it cannot accidentally exceed the limit. Hard
/// clamps remain authoritative if content bounds require a larger change.
pub fn price_with_slew(
    commodity: &Commodity,
    stock: u32,
    target_stock: u32,
    previous_price: u64,
) -> u64 {
    let raw = raw_price(commodity, stock, target_stock);
    let previous = previous_price as f64;
    let max_delta = previous * PRICE_SLEW_LIMIT;
    let lower = previous - max_delta;
    let upper = previous + max_delta;
    let limited = raw.clamp(lower, upper);

    // f64::round is half away from zero. Keep the rounded integer inside
    // the real-valued slew interval as well; otherwise rounding 125.6 from
    // an old price of 100 could produce 126, a 26% change.
    let rounded = limited.round().clamp(lower.ceil().max(0.0), upper.floor());
    round_and_clamp(rounded, commodity)
}

/// Advance state by one deterministic economy tick.
///
/// For each market in content order, and each listing in listing order:
/// production is added with saturating arithmetic, consumption is subtracted
/// with saturating arithmetic, and the cached price is recomputed from the
/// resulting stock. The tick counter advances after all markets. The content
/// and state must have been constructed/validated together, as by
/// [`Economy::new`]; malformed manually assembled state may panic.
pub fn economy_tick(state: &mut EconomyState, commodities: &[Commodity], markets: &[Market]) {
    debug_assert_eq!(state.markets.len(), markets.len());

    for (market_index, market) in markets.iter().enumerate() {
        let market_state = &mut state.markets[market_index];
        debug_assert_eq!(market_state.stocks.len(), commodities.len());
        debug_assert_eq!(market_state.prices.len(), commodities.len());

        for listing in &market.listings {
            let index = listing.commodity_id as usize;
            let stock = market_state.stocks[index]
                .saturating_add(listing.production_per_tick)
                .saturating_sub(listing.consumption_per_tick);
            market_state.stocks[index] = stock;

            let target = listing.target_stock();
            let previous_price = market_state.prices[index];
            market_state.prices[index] =
                price_with_slew(&commodities[index], stock, target, previous_price);
        }
    }

    state.tick = state.tick.saturating_add(1);
}

/// Raw, unrounded and unclamped stock-relative price.
fn raw_price(commodity: &Commodity, stock: u32, target_stock: u32) -> f64 {
    let target = target_stock.max(1) as f64;
    let ratio = stock as f64 / target;
    let deviation = if ratio < 1.0 {
        1.0 - ratio
    } else {
        -(ratio - 1.0) / 2.0
    };
    commodity.base_price as f64 * (1.0 + PRICE_GAIN * deviation)
}

/// Round once, then apply the commodity's hard price bounds.
fn round_and_clamp(raw: f64, commodity: &Commodity) -> u64 {
    let rounded = raw.round();
    if rounded <= commodity.min_price as f64 {
        commodity.min_price
    } else if rounded >= commodity.max_price as f64 {
        commodity.max_price
    } else {
        rounded as u64
    }
}

/// Validate the content invariants needed by the index-based state.
fn validate_content(commodities: &[Commodity], markets: &[Market]) {
    for (index, commodity) in commodities.iter().enumerate() {
        assert_eq!(
            commodity.id as usize, index,
            "commodity IDs must be contiguous in content order"
        );
        assert!(
            commodity.min_price < commodity.max_price,
            "commodity {} must have min_price < max_price",
            commodity.id
        );
    }

    for (market_index, market) in markets.iter().enumerate() {
        let mut seen = vec![false; commodities.len()];
        for listing in &market.listings {
            let index = listing.commodity_id as usize;
            assert!(
                index < commodities.len(),
                "market {market_index} lists unknown commodity {}",
                listing.commodity_id
            );
            assert!(
                !seen[index],
                "market {market_index} lists commodity {} more than once",
                listing.commodity_id
            );
            assert!(
                listing.production_per_tick != 0 || listing.consumption_per_tick != 0,
                "market {market_index} has an empty listing for commodity {}",
                listing.commodity_id
            );
            seen[index] = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn food() -> Commodity {
        Commodity::new(0, "Rations", 42, 12, 160)
    }

    fn test_economy() -> Economy {
        Economy::new(
            vec![
                Commodity::new(0, "Rations", 42, 12, 160),
                Commodity::new(1, "Raw ore", 80, 20, 300),
            ],
            vec![
                Market::new(
                    "veyra-station",
                    vec![MarketListing::new(0, 14, 8), MarketListing::new(1, 0, 6)],
                ),
                Market::new("belt-relay", vec![MarketListing::new(1, 12, 0)]),
            ],
        )
    }

    #[test]
    fn target_stock_uses_rates_and_minimum() {
        assert_eq!(target_stock(14, 8), 88);
        assert_eq!(target_stock(0, 0), MIN_TARGET_STOCK);
        assert_eq!(MarketListing::new(0, 14, 8).target_stock(), 88);
    }

    #[test]
    fn price_responds_to_shortage_and_surplus() {
        let commodity = food();
        let at_target = price_at_stock(&commodity, 88, 88);
        let shortage = price_at_stock(&commodity, 44, 88);
        let surplus = price_at_stock(&commodity, 176, 88);

        assert_eq!(at_target, 42);
        assert_eq!(shortage, 61); // 42 * 1.45 = 60.9, rounded.
        assert_eq!(surplus, 23); // 42 * 0.55 = 23.1, rounded.
        assert!(shortage > at_target);
        assert!(surplus < at_target);
    }

    #[test]
    fn price_hard_clamps_and_slew_limit_are_applied() {
        let commodity = Commodity::new(0, "Test goods", 100, 20, 150);

        assert_eq!(price_at_stock(&commodity, 0, 100), 150);
        assert_eq!(price_at_stock(&commodity, 1_000, 100), 20);
        assert_eq!(price_with_slew(&commodity, 0, 100, 100), 125);
        assert_eq!(price_with_slew(&commodity, 1_000, 100, 100), 75);

        let tightly_capped = Commodity::new(0, "Capped goods", 100, 20, 110);
        assert_eq!(price_with_slew(&tightly_capped, 0, 100, 100), 110);
    }

    #[test]
    fn tick_applies_production_then_consumption_before_pricing() {
        let mut economy = Economy::new(
            vec![Commodity::new(0, "Goods", 100, 1, 1_000)],
            vec![Market::new("market", vec![MarketListing::new(0, 2, 1)])],
        );

        // Target is max(20, 4 * (2 + 1)) = 20. One tick changes 20 -> 21.
        economy.tick();
        assert_eq!(economy.state.tick, 1);
        assert_eq!(economy.stock(0, 0), Some(21));
        assert_eq!(economy.price(0, 0), Some(98));
    }

    #[test]
    fn tick_is_deterministic_across_replays_and_clones() {
        let mut first = test_economy();
        let mut second = test_economy();

        for _ in 0..1_000 {
            first.tick();
            second.tick();
        }
        assert_eq!(first.state, second.state);

        // A cloned checkpoint must continue along exactly the same trajectory.
        let mut resumed = first.clone();
        for _ in 0..1_000 {
            first.tick();
            resumed.tick();
        }
        assert_eq!(first.state, resumed.state);
    }
}
