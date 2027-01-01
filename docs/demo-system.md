# Pocket Solar System — Demo Content Spec

Status: draft, to be implemented by the demo crate in M3. Numbers are
initial; the system definition should live as data (`crates/stellar-demo/
assets/system.toml` or a Rust builder) so tuning does not require engine
changes.

## Scaling

| Quantity | Real scale | Pocket scale | Factor |
|---|---|---|---|
| Body radii | R | R / 100 | 1/100 |
| Distances | d | d / 1000 | 1/1000 |
| Masses | M | M / 100 | 1/100 (density ×10) |
| Surface gravity | g | g / 100 | (mass/r²: /100 ÷ /100²) |
| Orbital periods | T | T / (√1000 · 100^1.5 / 100^0.5)… | see note |

Note: with r → r/1000 and M → M/100, Kepler period T ∝ √(r³/M) → T/1000·√1000
≈ T/31.6. So a 1-year orbit becomes ~11.5 days; a binary with a 1-year
period becomes ~11 days — too slow for a demo. The binary separation is
therefore shrunk further (see below) so the binary period is ~2 hours and
planet years are ~10-40 minutes: the whole system visibly *moves* in a
coffee break, and crossing it at consistent thrust takes ~10 minutes.

## Composition (per requirements)

- **2 stars, unevenly sized**: primary "Astraea" (hot, ~1.2e29 kg, r 6.0e6 m)
  and companion "Vesper" (~3.0e28 kg, r 3.2e6 m, cooler/redder), in a
  circumbinary binary with period ~2 h, separation ~3.0e7 m, eccentricity
  0.15. This is a deliberately tight, visually dramatic binary.
- **6 planets**, circumbinary, in a hierarchy of resonances-ish spacings
  (not required to be stable > 2 h, but should not visibly collapse in the
  first 30 min): rocky inner pair, a gas giant, an ice giant, a desert
  world, and an outer cold world. Radii 2.0e5 – 8.0e5 m, masses 1e23 – 5e25 kg.
- **Moons**: varying 0–4 per planet (total ~12). The gas giant gets 4
  (including one large, tidally locked moon), the ice giant 2, one rocky
  planet 1, the rest 0. Moon orbits 3–8 planetary radii, periods 1–6 h.
- **25 dwarf planets**, mostly in a Kuiper-like belt at 2.5–4.5e8 m plus a
  few scattered on eccentric orbits. Radii 1.5e4 – 6.0e4 m.
- **Asteroids**: ~200 gravitating (≥1e9 kg) in a belt between two planets,
  plus ~2,000 visual-only instanced rocks (no gravity) for density.
- **Comets**: 8 on highly eccentric orbits (perihelion inside the inner
  system, aphelion in the outer belt) with a faint tail visual when near a star.
- **Ship**: starts in a stable-ish parking orbit around the innermost
  planet; thrust tuned so a full-throttle crossing of the 9.0e8 m system
  takes ~10 minutes (~1.5 km/s sustained, with gravity assists available).

## Initial conditions

- Binary state from Keplerian elements about the barycentre (positions/
  velocities computed from a, e, and phase — never hand-picked velocities).
- Planets: circular-ish (e ≤ 0.08) circumbinary orbits, inclinations
  ≤ 3°, placed at distinct phases so the scene is interesting at t=0.
- Moons: prograde circular orbits about their planet.
- Belts: random inclinations/eccentricities with a fixed seed (42) so
  screenshots are reproducible.
- The whole system is recentred on its centre of mass at spawn; the
  physics world is barycentric.

## Interaction targets

Every planet, moon, dwarf, and asteroid ≥ 1e9 kg is a gravity source and a
collision candidate. Stars are collision candidates (surface) and light
sources. The ship can rendezvous, orbit, land-adjacent, and (later) dock.
At least one moon should sit near its Roche limit for a later destruction
demo (flagged in the system definition, not triggered in v0.1).
