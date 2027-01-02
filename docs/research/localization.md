# Research brief: Localization for dialogue and HUD (JSON)

Status: decision-grade recommendation, pre-implementation. No engine code.
Audience: implementers of the dialogue, quest, content-validation, and UI layers.
Inputs read: `docs/research/dialogue-schema.md`, `docs/research/quests.md` (§7),
and `docs/research/quests-runtime.md` (§7 UI contract).

## 0. Recommendation

Use one in-memory strings registry keyed by stable, locale-independent IDs.
Dialogue lines, choices, disabled reasons, speaker labels, quest-tracker text,
and all other visible HUD text must reference keys; display literals belong only
in locale files. Resolve text at the presentation boundary, never in the quest
or dialogue simulation. Thus changing language changes neither dialogue flow,
quest state, nor saved state.

English (`en`) is the required base locale. Other locales are optional and use
per-key fallback. Load and validate every strings table before gameplay; the
runtime resolver performs no filesystem I/O.

## 1. Files and message values

Use `strings/<locale>.json`, where `<locale>` is a canonical BCP 47 tag such as
`en`, `fr`, `pt-BR`, or `pl`. Each file is one flat JSON object. Dots in keys are
ordinary key characters, not nested JSON objects:

```jsonc
// strings/en.json
{
  "dialogue.mara.haul_greeting": "You have a hauling job for me.",
  "dialogue.choice.take_haul_job": "Take the hauling job",
  "dialogue.choice.requires_standing": "Requires neutral standing",
  "speaker.npc.mara.name": "Mara Voss",
  "hud.quest.title.haul_ore_vexa": "Haul Ore to Vexa Port",
  "hud.quest.progress.haul_ore_vexa.hand_over": {
    "one": "{count} ore remains to be delivered",
    "other": "{count} ore remain to be delivered"
  },
  "hud.status.docked": "Docked"
}
```

A value is either:

- a UTF-8 string for a message without grammatical plural selection; or
- an object mapping CLDR plural categories to strings, for a plural message.
  Valid categories are `zero`, `one`, `two`, `few`, `many`, and `other`.
  `other` is always required. Every category required by that locale's CLDR
  rules must also be present; for example, English requires `one` and `other`,
  while Polish requires `one`, `few`, `many`, and `other`.

Reject duplicate keys within a locale file, unknown categories, nested/non-string
plural values, and missing required categories. The same key in different locale
files is intended, not a duplicate. A key must have the same value shape (string
versus plural object) in every locale that defines it.

`audio`, `viseme_track`, `animation`, and `portrait` remain opaque asset keys;
they are not lookups in the strings registry. Localized voice assets, if added,
need a separate presentation contract.

## 2. Key contract

Keys are case-sensitive, stable content IDs, never display text, runtime entity
IDs, or locale-suffixed names. Use lowercase dot-separated snake_case segments,
for example `^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)*$`. Recommended namespaces:

| Key shape | Used for |
|---|---|
| `dialogue.<character>.<line_id>` | Spoken line text |
| `dialogue.choice.<choice_id>` | Reusable choice label |
| `dialogue.<tree>.<node>.choice.<choice_id>` | Context-specific choice label when IDs are reused |
| `dialogue.choice.<reason_id>` or a node-qualified equivalent | Disabled-choice reason |
| `speaker.<id>.name` | NPC/station speaker label |
| `hud.quest.title.<quest_id>` | Quest title |
| `hud.quest.stage.<quest_id>.<stage_id>` | Stage label |
| `hud.quest.objective.<quest_id>.<objective_id>` | Objective label |
| `hud.quest.progress.<quest_id>.<objective_id>` | Count/progress text, normally plural |
| `hud.hail.<reason>`, `hud.status.<status>`, `hud.error.<code>` | Hailing, status, and error text |
| `hud.common.<label>` | Static HUD controls and other shared labels |

These are recommended namespaces, not a runtime derivation algorithm: authors
assign stable keys explicitly so renaming a node does not silently change text.
Every `line.text`, `choice.text`, and `choice.disabled_reason` is a key. HUD
labels and speaker names are keys too, including static labels such as “Close”.

**Schema clarification:** the inline `title` values in `quests.md` §9 and
`dialogue-schema.md` §8 are authoring metadata only. If a title is rendered in
QuestTracker or another HUD, its content reference must be a key (or a separate
`title_key` field); the raw title must not be rendered. The same applies to NPC
`name` values used as speaker labels. This brief clarifies the contract without
changing those schema files.

## 3. Fallback and locale selection

For each key independently, resolve in this order, removing duplicate locales:

1. the exact requested locale (`fr-CA`);
2. its primary language subtag (`fr`);
3. the required base locale (`en`).

If no table contains the key, content validation fails. There is no fallback to
another key, a raw key, or an inline literal. An unknown requested locale simply
exhausts its exact/base entries and uses `en`; a missing key in a non-default
locale is therefore a normal fallback case, while a missing key in `en` is an
error. For example, `fr-CA` tries `fr-CA.json`, then `fr.json`, then `en.json`.

Fallback is per key, not per whole locale: a partially translated locale may
mix translated keys with English keys. When a plural entry is absent from an
earlier table, fall back to the whole entry in the next table; do not combine
categories from different locales. Plural rules are those of the table that
supplied the selected entry. If English supplied the entry, English rules apply,
even when the requested locale is Polish or Portuguese.

All tables are loaded at startup and cached immutably. Changing the selected
locale rebuilds only the presentation projection; open dialogue sessions and
quest state remain unchanged.

## 4. Placeholders and pluralization

Use named placeholders such as `{count}`, `{item}`, `{target}`, and `{quest}`.
Substitution is the only formatting operation: no expressions, conditionals,
loops, HTML, or inline formatting markup. JSON string escapes may represent line
breaks. A missing required value is an error, not an empty string.

For plural messages, select a category using the integer `count` and the CLDR
plural rules for the selected entry's locale, then substitute placeholders.
Never hard-code `count == 1`, and never truncate a non-integer count. Counts are
presentation inputs; they do not alter authoritative quest progress.

For example, English uses `one` for `1` and `other` for `0`, `2`, and `21`.
Polish uses `one` for `1`, `few` for `2` and `22`, and `many` for `5`. An
incomplete plural entry is a validation error; runtime does not guess a form.

## 5. Validation and error behavior

Content validation must check:

- key syntax, duplicate JSON keys within each locale file, and allowed value
  shapes/categories;
- presence of every referenced dialogue and HUD key in the required `en` table;
- complete plural category sets for each locale that defines a plural entry;
- placeholder syntax and integer plural inputs at the call/validation boundary.

When strings are loaded with a pack, a key absent from the effective fallback
chain is a typed content error naming the file and field, consistent with
`dialogue-schema.md` §6. A missing translation in a non-default locale is not an
error when `en` contains the key. If strings are intentionally omitted entirely,
retain the existing warning-only degradation described in `dialogue-schema.md`
§6.3, but such a pack is not release-valid under this contract. The runtime must
not silently display an unresolved key.

## 6. Acceptance tests

Implement these as headless resolver/validator tests, with content fixtures and
`stellar-demo --validate-content` coverage where applicable:

| Test | Required assertion |
|---|---|
| `dialogue_and_hud_keys_resolve` | Line, choice, disabled reason, speaker, quest title/stage/objective, and static HUD labels render their strings, never raw keys or IDs. |
| `fallback_is_per_key_and_locale_aware` | `fr-CA` tries exact then `fr` then `en`; one missing key falls back while another translated key remains French. |
| `missing_english_key_is_validation_error` | Removing a referenced key from `en` produces a typed file/field error; omitting it only from `fr` does not. |
| `english_plural_categories` | Counts `0`, `1`, `2`, and `21` select `other`, `one`, `other`, and `other`, with correct placeholder substitution. |
| `plural_rules_are_locale_specific` | Polish counts `1`, `2`, `5`, and `22` select `one`, `few`, `many`, and `few`; no English `n == 1` shortcut is used. |
| `plural_fallback_uses_supplied_table_rules` | When a non-English plural entry is absent and English supplies it, English categories/rules are used rather than the requested locale's rules. |
| `invalid_plural_messages_are_rejected` | Missing `other`, a missing required category, unknown category, mixed string/plural shapes, and non-integer counts fail validation or resolution. |
| `duplicate_keys_and_missing_values_are_rejected` | Duplicate JSON keys and absent placeholders produce errors rather than silent overwrite/empty text. |
| `language_switch_does_not_mutate_simulation` | Switching locale changes rendered text only; dialogue node, choice IDs, effects, quest progress, and saved state are unchanged. |

## 7. Sources

- `docs/research/dialogue-schema.md` §§1, 2.2–2.3, 6, and 7: key references,
  validation, loading, and immutable content caching.
- `docs/research/quests.md` §7: localisation by key and `strings/` tables.
- `docs/research/quests-runtime.md` §7: DialoguePanel and QuestTracker UI
  projections consume committed state without owning display text.
