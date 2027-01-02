# Terrain UI: biome readouts and minimap hints

**Status:** implementation design only; no terrain or UI code is changed by this document.  
**Inputs:** `docs/research/terrain-impl.md`, `docs/adr/0015-terrain-heightfield.md`, `docs/research/biomes.md`, `docs/research/scanning.md`, `docs/research/suit-hud.md`, and the current demo HUD/scanning adapters.

## 1. Scope and invariants

Ship a small, presentation-only terrain readout and a local patch minimap for the single authored Veyra patch. The UI must not change terrain generation, collision, walking, scanning, or physics state.

The following are acceptance criteria:

- The immutable baked `HeightGrid` is the only source for terrain height, slope, moisture-dependent biome queries, and scan samples. Never use chunk vertices, LOD, skirts, render transforms, or pre-erosion fBm as a UI fallback.
- The UI calls the same shared `biome_at`/material pipeline as mesh building and handheld scans. It does not implement a visual-only or HUD-only classifier. Biomes remain presentation/scan data and never affect traction, grounding, generation, or physics.
- The first slice retains the dry scope: low wet ground is labelled dry shore/wetland, not a liquid ocean. No sea level, swimming, water collider, shoreline flooding, or water-depth claim is added.
- Terrain truth is not player knowledge. A loaded grid must not reveal an unscanned biome in the HUD or minimap. Unknown information is shown explicitly as `UNKNOWN`/`?`.
- Patch containment and player/marker positions are resolved in f64 before display. Outside the patch, do not clamp the position into an edge cell or sample the grid; show `OFF PATCH`.
- View models, symbols, and formatting are deterministic and ephemeral. No wall clock, RNG, render-frame count, camera LOD, or `HashMap` iteration order may affect them. Do not serialize a minimap or formatted HUD view.

## 2. Data flow and module boundaries

Use a pure demo-side view module, with Bevy wiring kept separate:

```text
crates/stellar-engine/src/terrain/biome.rs
  shared TerrainSample + biome_at/material pipeline

crates/stellar-demo/src/terrain_ui.rs
  scan-knowledge gate, TerrainReadoutView, MinimapView, ASCII formatting

crates/stellar-demo/src/main.rs (later wiring)
  read-only adapter from suit/frame/scan state; separate HUD entities
```

The adapter resolves the controlled suited actor, its body attitude, the authored `SurfaceAnchor`, and the f64 patch coordinate. For an inside sample it obtains grid height and central-difference slope, evaluates the independent moisture field, and calls the shared classifier once. The resulting raw sample is kept separate from `TerrainKnowledge` so the view builder cannot accidentally display truth before a scan.

```text
TerrainSample {
    x_m, y_m, height_m, slope, moisture,
    biome, material,
}

TerrainKnowledge {
    Unknown,
    SurveyHint { coarse_class, x_m, y_m, content_version },
    Measured   { sample: TerrainSample, content_version },
}
```

A Survey hint is reduced to a coarse class such as `VEGETATED`, `WET_GROUND`, `ROCK`, `ICE`, or `REGOLITH`; it does not expose the exact biome, material, elevation, slope, or moisture value. A handheld Detailed sample exposes the exact shared result at its recorded `(x_m, y_m)`. Moving the suit does not silently refresh or reclassify an old sample.

**Prerequisite:** the current body-only `ScanRecord` cannot represent a ground coordinate. Before wiring this UI, extend the existing scanning knowledge model (or its versioned snapshot section) with coordinate/cell identity for handheld terrain surveys. Persist only that scan knowledge and its content version, never the derived readout/minimap. If that prerequisite is not landed, the UI must remain unknown rather than bypass the gate.

Orbital biome prediction is deferred in this slice. In particular, do not resurrect pre-erosion fBm or coarse proxy heights to fill the minimap; that would violate the terrain implementation's single-grid rule. A later prediction feature must be labelled `PREDICTED`, use uncertainty ranges/ties, and remain distinct from measured cells.

## 3. Biome readout

Place a separate fixed-row text panel above the existing suit panel, leaving the ship/performance HUD unchanged. Use ASCII labels as well as any colour so state is never colour-only.

| Knowledge/state | Required display |
|---|---|
| No patch, no terrain profile, or outside patch | `TERRAIN: NO PATCH` or `TERRAIN: OFF PATCH`; `BIOME: UNKNOWN` |
| Patch loaded but no handheld terrain knowledge | `TERRAIN: UNSCANNED`; `BIOME: UNKNOWN`; local values hidden |
| Handheld Survey knowledge | `TERRAIN: SURVEY HINT`; `CLASS: <coarse class>`; `ESTIMATED - DETAILED REQUIRED` |
| Handheld Detailed knowledge | `TERRAIN: MEASURED`; `BIOME: <name>`; `MATERIAL: <name>`; `ELEV`, `SLOPE`, and `MOISTURE BAND` from the same sample |

A Detailed row also shows the sample coordinates, for example `AT x=120.0 y=-40.0 m`, because the readout describes that sample rather than the actor's current position. Survey rows show their approximate sample coordinate and never claim area coverage. Use stable display names and units; format non-finite or unavailable values as `n/a`, never `NaN` or `inf`.

The display-name adapter must reconcile the provisional classifier's combined water/shore variant with the dry v0.3 contract. It must not print `OCEAN`, imply reflective liquid water, or invent a water-depth estimate.

## 4. Minimap hints

Use a separate bottom-right ASCII minimap with a fixed **16 x 16 cells** covering the 4096 m patch (**256 m per cell**). Patch east is right and patch north is up. The map is a knowledge overlay, not a rendered terrain copy and not a navigation/physics system.

| Symbol | Meaning |
|---|---|
| `?` | unknown; no scan knowledge for this cell |
| lowercase `v`, `w`, `r`, `i`, `s` | Survey coarse hint: vegetation, wet ground, rock, ice, regolith |
| uppercase `V`, `W`, `R`, `I`, `S` | handheld Detailed measurement at a point in this cell |
| `!` | multiple conflicting knowledge records in the cell |
| `*` | suited player marker |
| `A` | authored patch anchor |

A cell symbol is a sample/hint location, not a claim that every square metre in the 256 m cell has that biome. The readout retains the exact Detailed sample coordinate. If several records occupy one cell, identical knowledge may share a symbol; otherwise show `!`. Resolve same-stage ordering deterministically by simulation completion step and stable scan identity, with Detailed outranking Survey; never use wall-clock arrival order.

The player and anchor markers are navigation overlays and may be shown without biome knowledge. An off-patch player produces an `OFF PATCH` status and no clamped marker. Unscanned cells remain `?` even when the grid, meshes, or all LODs are loaded. Do not add fog-of-war based on camera visibility, resource/anomaly markers, props, pathfinding, or map-driven movement.

## 5. Required tests

### Pure/headless tests

1. `terrain_readout_matches_shared_sample`: at identical profile/grid/moisture/`(x,y)`, UI biome and material equal the mesh and handheld classifier result, including normalized height and slope.
2. `terrain_readout_is_scan_gated`: no scan, orbital-only records, and Survey hints never expose exact hidden biome/material/local values; Detailed exposes them only at the recorded coordinate.
3. `terrain_readout_is_a_sample_not_live_truth`: moving the actor, changing camera LOD, or changing frames does not refresh an old measured sample or reveal the new location.
4. `terrain_readout_dry_scope`: low wet ground uses dry shore/wetland wording; no atmosphere still prohibits vegetation, and no ocean/liquid-water claim appears.
5. `terrain_readout_formatting_and_invalid_inputs`: units, rounding, sample coordinates, non-finite values, and off-patch states are stable and contain no `NaN`/`inf`.
6. `minimap_symbols_orientation_and_boundaries`: test all symbols, uppercase/lowercase knowledge distinction, east/right and north/up orientation, patch corners, anchor/player priority, and off-patch behaviour.
7. `minimap_does_not_reveal_loaded_grid`: with a fully baked grid but no scans, every biome cell is `?`; loading chunks or forcing LODs does not change knowledge.
8. `minimap_knowledge_aggregation_is_deterministic`: cover Survey versus Detailed, identical records, conflicting biomes (`!`), completion-step ties, stable identity ordering, and repeated derivation.
9. `minimap_coordinate_roundtrip`: test negative coordinates, cell edges, exact Detailed coordinates, patch boundary containment, and outside-patch rejection.
10. `terrain_ui_snapshot_roundtrip`: reload coordinate-aware scan knowledge and reconstruct the same views; no minimap/view state is serialized and stale content versions do not display as current measurements.
11. `terrain_ui_is_presentation_only`: with UI enabled/disabled, map toggles, LOD changes, pause, and frame switches, 100 macro physics steps are bitwise identical and scan records are unchanged.
12. `terrain_ui_ascii_layout_no_clipping`: at 1280x720 and 1920x1080, the readout, minimap, legend, and simultaneous suit warnings fit without wrapping, tofu, or overlap.

Add an instrumented test that view updates do not call the classifier per frame; classification occurs at scan/sample creation, while marker movement only updates presentation coordinates.

### Visual/integration gates

Exercise unknown -> Survey hint -> Detailed measurement -> move away -> return, plus save/load mid-EVA, content-version invalidation, patch exit/re-entry, and WebGL2. Capture Veyra at eye level and verify that measured readouts and minimap symbols agree with the visible dry biome distribution. Run the existing ADR-0008 surface-walk budget gate with the additional HUD/minimap wiring; do not treat layout estimates as measured performance.

## 6. Sequencing and deferred work

1. Land coordinate-aware handheld scan knowledge and reconcile dry biome display names.
2. Add the pure readout/minimap view models, knowledge gate, formatters, and headless tests.
3. Wire separate HUD entities after fixed simulation updates; keep physics and existing ship/suit panels unchanged.
4. Run snapshot, layout, visual, WebGL2, and ADR-0008 gates.

Deferred: orbital prediction, full-area biome mapping, dynamic fog, resources/anomalies on the minimap, pathfinding, true water, multiple patches, and any biome effect on physics.
