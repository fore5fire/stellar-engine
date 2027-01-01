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
planet years are ~2.9–15 hours: the whole system visibly *moves* over a
coffee break, and crossing it at consistent thrust takes ~10 minutes.

## Composition (per requirements)

- **2 stars, unevenly sized**: primary "Astraea" (hot, 1.2e29 kg, r 6.0e6 m)
  and companion "Vesper" (3.0e28 kg, r 3.2e6 m, cooler/redder), in a binary
  with period 2 h and eccentricity 0.15. Kepler's third law at the total
  mass 1.5e29 kg fixes the semi-major axis at ~2.36e8 m (periapsis
  ~2.01e8 m, apastron ~2.71e8 m — a 3.0e7 m separation would give a
  ~5-minute period, not 2 h). This is a deliberately tight, visually
  dramatic binary.
- **6 planets**, circumbinary, every periapsis outside the binary apastron
  plus a 2.5e7 m margin. Semi-major axes 3.0, 3.8, 4.8, 6.0, 7.4, 9.0e8 m
  (periapsides 2.99, 3.61, 4.70, 5.70, 7.10, 8.73e8 m), e ≤ 0.05:
  rocky inner pair (Veyra, Ondine), a gas giant (Corvina), an ice giant
  (Thalia), a desert world (Kestrel), and an outer cold world (Sirocco).
  Radii 2.4e5 – 8.0e5 m, masses 8.0e23 – 5.0e25 kg. Verified stable for
  2 h of simulated time by the `stability_2h` soak test.
- **Moons**: varying 0–4 per planet (total 12). The gas giant gets 4
  (including one large, tidally locked moon), the ice giant 2, one rocky
  planet 1, the desert world 2, the outer cold world 3. Moon orbits
  3.6–8 planetary radii (minimum 3.5 radii), prograde circular.
- **25 dwarf planets**: 20 in a Kuiper-like belt at 5.5–8.0e8 m plus 5
  scattered on eccentric orbits (7.0–9.5e8 m, e 0.25–0.45, periapsis
  ≥ 3.85e8 m). Radii 1.5e4 – 6.0e4 m.
- **Asteroids**: ~200 gravitating (≥1e9 kg) in a belt between Ondine and
  Corvina at 4.2–4.6e8 m (e ≤ 0.02), plus ~2,000 visual-only instanced
  rocks (no gravity) for density.
- **Comets**: 8 on eccentric orbits with perihelion ≥ 2.9e8 m (outside
  the binary apastron) and aphelion ≥ 6.0e8 m, with a faint tail visual
  when near a star.
- **Ship**: starts in a parking orbit at 2.5 radii around the innermost
  planet (Veyra); thrust tuned so a full-throttle crossing of the
  ~9.3e8 m system takes ~10 minutes (~1.5 km/s sustained, with gravity
  assists available).

## Initial conditions

- Binary state from Keplerian elements about the barycentre (positions/
  velocities computed from a, e, and phase — never hand-picked velocities).
- Planets: circular-ish (e ≤ 0.05) circumbinary orbits, inclinations
  ≤ 3°, placed at distinct phases so the scene is interesting at t=0.
  Periapsis clearance from the binary apastron is enforced by test
  (`planet_periapsides_clear_of_binary_apastron`).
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
