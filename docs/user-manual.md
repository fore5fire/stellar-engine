# Stellar — User Manual

**Version: v0.1.0** — the first flyable demo: a pocket binary-star solar
system with a real n-body simulation. This manual covers the released
demo only. Planned-but-not-yet-implemented features are listed honestly
under [Limitations](#limitations).

## Getting started

### Download

Desktop builds are published on the
[GitHub releases page](https://github.com/fore5fire/stellar-engine/releases)
— download the **v0.1.0** release and pick the archive for your platform:

| Platform | Archive |
|---|---|
| Linux x86_64 | `stellar-demo-linux-x86_64.tar.gz` |
| Windows x86_64 | `stellar-demo-windows-x86_64.tar.gz` |
| macOS (Apple Silicon, arm64) | `stellar-demo-macos-arm64.tar.gz` |

Extract the archive and run the `stellar-demo` executable (or
`stellar-demo.exe` on Windows). No installer or account is required.

### Play in a browser

A web (WASM) build is hosted at:

**<https://stellar.walrus.sturdyhippo.com/>**

Open it in a modern browser and click the game window to start flying.
The web build needs JavaScript and WebAssembly enabled.

### System requirements

The project does not publish hard minimum specifications yet. In
practice, v0.1.0 needs:

- A 64-bit Windows, Linux, or Apple-silicon Mac (desktop build), or a
  modern browser that supports WebAssembly/WebGPU (web build).
- A GPU capable of running a 3D (WebGPU) application.
- A mouse and keyboard. The window opens at 1280×720 and can be
  resized.

If the game runs slowly, see [Performance](#performance).

## Controls

Click in the game window to capture the mouse. The camera follows
behind your ship (about 90 m back, slightly above and to the right).

| Input | Action |
|---|---|
| Mouse (captured) | Yaw / pitch the ship. There is no roll key. |
| Click (uncaptured) | Capture the mouse |
| Esc | Release / re-capture the mouse |
| **W** / **S** | Thrust forward / reverse |
| **A** / **D** | Strafe left / right |
| **R** / **F** | Thrust up / down |
| **Shift** (left or right) | Torch boost — 4× thrust while held |
| **1** | Time warp 1× |
| **2** | Time warp 10× |
| **3** | Time warp 100× |
| **4** | Time warp 1000× |
| **P** | Pause / resume the simulation |
| **H** | Show / hide the HUD |
| **O** | Show / hide predicted orbit lines (on by default) |

### The ship

You fly the ship **Meridian**, starting in a parking orbit about the
innermost planet, Veyra, facing the planet.

- **Newtonian thrust.** Thrust points along the ship's current
  orientation: **W** pushes the ship where its nose points, and the
  other keys push along the ship's side and vertical axes. Gravity
  still acts on the ship the whole time — thrust fights gravity, it
  does not replace it.
- **No speed limit.** There is no drag, no terminal velocity, no fuel
  gauge, and no speed cap. Hold **W** long enough and you will outrun
  the system — and (see below) leave no orbit line, because you are no
  longer bound to anything.
- **Torch drive.** Base thrust is 3,000 m/s²; holding **Shift**
  multiplies it by 4 (12,000 m/s²). At full thrust, crossing the whole
  ~9.3×10⁸ m system takes roughly 10 minutes of sim time. This is a
  demo drive, not a realistic chemical engine.
- **Time warp is real sim time.** Warp multiplies how much simulation
  time advances per real second, using the same fixed 1-second physics
  steps — it does not freeze or simplify the physics. Pausing stops
  sim time entirely. On a slow machine at extreme warp the game may
  drop accumulated steps to keep up, so 1000× may effectively run
  slower than 1000×.

### HUD

The HUD (top-left, toggle with **H**) shows:

- The number of bodies in the system, the current warp, and `PAUSED`
  when paused.
- Your speed relative to the nearest body, plus your barycentric
  (system-wide) speed in m/s and as a fraction of light speed.
- Simulation time elapsed.
- Frame rate and frame/physics timings — useful if it stutters.
- A reminder of the controls.

### Predicted orbit lines

With **O** on (the default), a dotted line of markers traces the
ship's predicted orbit about its nearest massive body. It is a
two-body calculation only — it ignores the gravity of everything
else, so it is a guide, not a promise. The line disappears when you
are not on a bound (elliptical) orbit around that body, for example
after a slingshot or escape burn.

## The pocket system

The system is deliberately compressed — distances are 1/1000 of real
scale — so the whole thing visibly moves over a coffee break. The
binary stars complete an orbit in about 2 hours and planet years run
about 2.9–15 hours. Every launch starts from the same fixed initial
conditions, so the opening scene is always the same.

### The stars

| Star | Mass | Radius | Character |
|---|---|---|---|
| **Astraea** | 1.2×10²⁹ kg | 6.0×10⁶ m | Primary; hot and bright |
| **Vesper** | 3.0×10²⁸ kg | 3.2×10⁶ m | Companion; cooler and redder |

The two stars orbit each other in a tight, slightly elliptical
binary (eccentricity 0.15), ranging from about 2.01×10⁸ m to
2.71×10⁸ m apart. Watch them wheel around their common centre —
everything else orbits the pair as a whole.

### The planets

All six planets orbit both stars together (circumbinary orbits),
starting from the inside out:

| Planet | Distance from stars* | Type | Moons |
|---|---|---|---|
| **Veyra** | 3.0×10⁸ m | Rocky | 1 |
| **Ondine** | 3.8×10⁸ m | Rocky | 0 |
| **Corvina** | 4.8×10⁸ m | Gas giant | 4 |
| **Thalia** | 6.0×10⁸ m | Ice giant | 2 |
| **Kestrel** | 7.4×10⁸ m | Desert world | 2 |
| **Sirocco** | 9.0×10⁸ m | Outer cold world | 3 |

\* Semi-major axis; orbits are nearly circular (eccentricity ≤ 0.05).
Planets have no published names for their moons beyond
`Planet I`, `Planet II`, etc.

Things to look for:

- **Veyra** is where you start. Its single moon orbits a few planet
  radii away.
- **Corvina**, the big gas giant, has four moons, including one large
  tidally locked moon.
- **Thalia** and the outer planets are cold and dimly lit — give the
  camera a moment to adapt when you arrive.
- Every planet is a real gravity source. Fly past one fast and you
  will be pulled, deflected, or captured. That is the point.

### Moons, dwarf planets, belts, and comets

- **12 moons** in total, orbiting their planets at 3.6–8 planetary
  radii. All are real gravitating bodies, so a close moon encounter
  bends your path.
- **25 dwarf planets**, mostly in a Kuiper-like belt at 5.5–8.0×10⁸ m
  from the stars, with 5 on eccentric scattered orbits out to
  9.5×10⁸ m.
- **Asteroid belt** between Ondine and Corvina (4.2–4.6×10⁸ m):
  200 gravitating asteroids that pull on you, plus about 2,000
  visual-only rocks that fill in the belt but have no gravity.
- **8 comets** on long, eccentric orbits that dive in from beyond
  6.0×10⁸ m and perihelion no closer than 2.9×10⁸ m — outside the
  binary's reach. Look for a faint tail when one swings near a star.

## Physics notes

This is a real simulation, not an animation:

- **Gravity is real (n-body).** Every body above 1×10⁹ kg — stars,
  planets, moons, dwarf planets, and the gravitating asteroids —
  pulls on every other body, including your ship. Orbits emerge from
  the physics; nothing is scripted to stay in place.
- **Collisions send you back, not forward.** Collision detection is
  swept (continuous), so even at extreme speed the ship cannot pass
  through a body. In v0.1.0, hitting a planet, moon, dwarf, asteroid,
  comet, or star respawns the ship at its starting parking orbit
  around Veyra, with a HUD notice showing what you hit and how fast.
  There is no damage, death, or score. Bodies do not collide with
  *each other* in v0.1.0 — only the ship is checked.
- **Time warp advances real sim time** using fixed 1-second physics
  steps (see [The ship](#the-ship)). Warp changes how fast the
  simulation runs, not how it is computed.
- **Energy is (nearly) conserved.** The integrator is a symplectic
  Yoshida-4 scheme, which keeps energy bounded over hours of sim
  time rather than drifting away. It is a numerical simulation, so
  energy is conserved to high accuracy, not to the last digit.
- Distances and masses are deliberately pocket-scaled (radii ÷100,
  distances ÷1000, masses ÷100), so surface gravity and orbital
  periods are compressed along with the geometry. Expect real
  *relative* behaviour — tides, slingshots, capture — at toy scale.

## Troubleshooting

### Black screen

- **Web:** reload the page, then click inside the game window. Make
  sure JavaScript and WebAssembly are enabled, and try a current
  Chrome, Edge, Firefox, or Safari. If the screen stays black, try the
  desktop build instead.
- **Desktop:** check that the window actually opened (it may be
  behind other windows), and that your graphics driver is up to date.
  Run the executable from a terminal so any error messages are
  visible.
- Clicking the window captures the mouse; **Esc** releases it. If the
  pointer disappears, press **Esc**.

### No audio

That is expected: v0.1.0 has no sound yet. Silence is not a bug.

### Performance

- Lower the time warp. High warp means many more physics steps per
  frame, which is the main cost of the simulation.
- Close other GPU-heavy applications, and try a smaller window.
- The HUD (**H**) shows FPS and physics timing; if physics time
  dominates, warp is the lever. If frame time dominates, resolution
  and GPU load are the levers.

### Capturing a screenshot for a bug report

Run the game with `--screenshot PATH` and it captures one frame after
about 3 seconds, then exits:

```sh
stellar-demo --screenshot bug-report.png
```

On Windows:

```powershell
stellar-demo.exe --screenshot bug-report.png
```

The PNG is written to the path you give. Please attach it to your
report — it shows exactly what you saw, including the HUD.

### Reporting a bug

File an issue at
<https://github.com/fore5fire/stellar-engine/issues> and include:

- The version (v0.1.0) and platform (desktop OS, or web browser).
- What you did, step by step, and what happened instead.
- A screenshot taken with `--screenshot` if possible.
- The warp and HUD speed shown when it happened, if relevant.

## Limitations

v0.1.0 is a flight demo, not a finished game:

- **No docking yet.** There is no station to dock with in v0.1.0;
  docking is planned for v0.2.
- **No saving.** There is no save or load. Every launch starts the
  same deterministic system, and quitting loses your position.
- **No audio, missions, scoring, or landing gameplay.** Fly, orbit,
  slingshot, and explore — that is the demo.
- **Assets are temporary.** The ship model is a provisional
  placeholder, and body surfaces are simple generated materials. They
  will be replaced; do not read much into how anything looks yet.
- **Collisions are ship-only respawns** (see
  [Physics notes](#physics-notes)). Body-to-body collisions and
  destruction are not modelled.
