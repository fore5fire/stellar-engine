//! Pure Rust localization primitives for stable content keys.
//!
//! A [`Localization`] registry contains immutable-by-convention string tables
//! keyed by locale and stable, locale-independent content key. Resolution is
//! performed per key in this order: exact requested locale, its primary
//! language, then English (`en`). A plural entry is selected as a whole; forms
//! are never combined between locales.
//!
//! This module deliberately has no I/O or serialization dependency. Content
//! loaders can populate it from JSON or other sources after validating their
//! input. The plural rules here are intentionally small integer rules: English
//! (and the default English-like rule) use `one`/`other`, Polish uses
//! `one`/`few`/`many`/`other`, and French uses `one`/`other`. Full CLDR rules
//! can be added without changing the registry or fallback API.

use std::collections::BTreeMap;
use std::fmt;

/// The required fallback locale.
pub const BASE_LOCALE: &str = "en";

/// CLDR plural category names used by the strings format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PluralCategory {
    Zero,
    One,
    Two,
    Few,
    Many,
    Other,
}

impl PluralCategory {
    pub const ALL: [Self; 6] = [
        Self::Zero,
        Self::One,
        Self::Two,
        Self::Few,
        Self::Many,
        Self::Other,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Zero => "zero",
            Self::One => "one",
            Self::Two => "two",
            Self::Few => "few",
            Self::Many => "many",
            Self::Other => "other",
        }
    }
}

impl fmt::Display for PluralCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A localized value: either plain text or a complete set of plural forms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    Text(String),
    Plural(BTreeMap<PluralCategory, String>),
}

impl Message {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text(text.into())
    }

    pub fn plural(forms: BTreeMap<PluralCategory, String>) -> Self {
        Self::Plural(forms)
    }

    pub fn is_plural(&self) -> bool {
        matches!(self, Self::Plural(_))
    }
}

/// The table entry selected for a key, including the locale whose plural rules
/// must be used. The locale is important when an entry falls back to English
/// while the requested locale is, for example, Polish.
#[derive(Clone, Copy, Debug)]
pub struct ResolvedMessage<'a> {
    pub message: &'a Message,
    pub locale: &'a str,
}

/// Errors produced while registering or resolving localized content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalizationError {
    InvalidKey(String),
    InvalidLocale(String),
    DuplicateKey {
        locale: String,
        key: String,
    },
    ShapeMismatch(String),
    InvalidPlural {
        locale: String,
        key: String,
        reason: String,
    },
    MissingKey {
        requested_locale: String,
        key: String,
    },
    ExpectedText {
        locale: String,
        key: String,
    },
    ExpectedPlural {
        locale: String,
        key: String,
    },
    MissingPluralForm {
        locale: String,
        key: String,
        category: PluralCategory,
    },
    MissingValue {
        key: String,
        placeholder: String,
    },
    InvalidPlaceholder {
        key: String,
        placeholder: String,
    },
}

impl fmt::Display for LocalizationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidKey(key) => write!(f, "invalid stable content key '{key}'"),
            Self::InvalidLocale(locale) => write!(f, "invalid locale tag '{locale}'"),
            Self::DuplicateKey { locale, key } => {
                write!(f, "duplicate content key '{key}' in locale '{locale}'")
            }
            Self::ShapeMismatch(key) => write!(
                f,
                "content key '{key}' changes between text and plural shapes"
            ),
            Self::InvalidPlural {
                locale,
                key,
                reason,
            } => {
                write!(f, "invalid plural '{key}' in locale '{locale}': {reason}")
            }
            Self::MissingKey {
                requested_locale,
                key,
            } => write!(
                f,
                "content key '{key}' is missing for locale '{requested_locale}' and its fallback chain"
            ),
            Self::ExpectedText { locale, key } => {
                write!(
                    f,
                    "content key '{key}' in locale '{locale}' is plural, not text"
                )
            }
            Self::ExpectedPlural { locale, key } => {
                write!(
                    f,
                    "content key '{key}' in locale '{locale}' is text, not plural"
                )
            }
            Self::MissingPluralForm {
                locale,
                key,
                category,
            } => write!(
                f,
                "plural '{key}' in locale '{locale}' has no '{category}' form"
            ),
            Self::MissingValue { key, placeholder } => write!(
                f,
                "content key '{key}' requires placeholder value '{placeholder}'"
            ),
            Self::InvalidPlaceholder { key, placeholder } => write!(
                f,
                "content key '{key}' contains invalid placeholder '{placeholder}'"
            ),
        }
    }
}

impl std::error::Error for LocalizationError {}

/// An in-memory collection of locale string tables.
#[derive(Clone, Debug, Default)]
pub struct Localization {
    tables: BTreeMap<String, BTreeMap<String, Message>>,
}

impl Localization {
    pub fn new() -> Self {
        Self::default()
    }

    /// Validate and insert one content value. Duplicate keys and changes in
    /// value shape are rejected rather than silently overwriting content.
    pub fn insert(
        &mut self,
        locale: impl Into<String>,
        key: impl Into<String>,
        message: Message,
    ) -> Result<(), LocalizationError> {
        let locale = locale.into();
        let key = key.into();

        if !is_valid_locale(&locale) {
            return Err(LocalizationError::InvalidLocale(locale));
        }
        if !is_valid_key(&key) {
            return Err(LocalizationError::InvalidKey(key));
        }
        if self
            .tables
            .get(&locale)
            .is_some_and(|table| table.contains_key(&key))
        {
            return Err(LocalizationError::DuplicateKey { locale, key });
        }
        if self.tables.values().any(|table| {
            table
                .get(&key)
                .is_some_and(|existing| existing.is_plural() != message.is_plural())
        }) {
            return Err(LocalizationError::ShapeMismatch(key));
        }
        if let Message::Plural(forms) = &message {
            validate_plural(&locale, &key, forms)?;
        }

        self.tables.entry(locale).or_default().insert(key, message);
        Ok(())
    }

    pub fn insert_text(
        &mut self,
        locale: impl Into<String>,
        key: impl Into<String>,
        text: impl Into<String>,
    ) -> Result<(), LocalizationError> {
        self.insert(locale, key, Message::text(text))
    }

    pub fn insert_plural(
        &mut self,
        locale: impl Into<String>,
        key: impl Into<String>,
        forms: BTreeMap<PluralCategory, String>,
    ) -> Result<(), LocalizationError> {
        self.insert(locale, key, Message::plural(forms))
    }

    /// Resolve one key using exact locale, primary language, then English.
    /// The returned locale identifies the table that supplied the whole entry.
    pub fn resolve(
        &self,
        requested_locale: &str,
        key: &str,
    ) -> Result<ResolvedMessage<'_>, LocalizationError> {
        if !is_valid_locale(requested_locale) {
            return Err(LocalizationError::InvalidLocale(
                requested_locale.to_string(),
            ));
        }
        if !is_valid_key(key) {
            return Err(LocalizationError::InvalidKey(key.to_string()));
        }

        for candidate in fallback_locales(requested_locale) {
            let Some((locale, table)) = self.tables.get_key_value(candidate) else {
                continue;
            };
            if let Some(message) = table.get(key) {
                return Ok(ResolvedMessage {
                    message,
                    locale: locale.as_str(),
                });
            }
        }

        Err(LocalizationError::MissingKey {
            requested_locale: requested_locale.to_string(),
            key: key.to_string(),
        })
    }

    /// Render a plain text message with named `{placeholder}` substitution.
    pub fn render(
        &self,
        requested_locale: &str,
        key: &str,
        values: &BTreeMap<String, String>,
    ) -> Result<String, LocalizationError> {
        let resolved = self.resolve(requested_locale, key)?;
        match resolved.message {
            Message::Text(template) => substitute(template, values, key),
            Message::Plural(_) => Err(LocalizationError::ExpectedText {
                locale: resolved.locale.to_string(),
                key: key.to_string(),
            }),
        }
    }

    /// Render plain text when no placeholders are required.
    pub fn text(&self, requested_locale: &str, key: &str) -> Result<String, LocalizationError> {
        self.render(requested_locale, key, &BTreeMap::new())
    }

    /// Select a plural form using the locale that supplied the entry, then
    /// substitute named values and the authoritative integer `{count}` value.
    pub fn render_plural(
        &self,
        requested_locale: &str,
        key: &str,
        count: u64,
        values: &BTreeMap<String, String>,
    ) -> Result<String, LocalizationError> {
        let resolved = self.resolve(requested_locale, key)?;
        let Message::Plural(forms) = resolved.message else {
            return Err(LocalizationError::ExpectedPlural {
                locale: resolved.locale.to_string(),
                key: key.to_string(),
            });
        };

        let category = plural_category(resolved.locale, count);
        let template =
            forms
                .get(&category)
                .ok_or_else(|| LocalizationError::MissingPluralForm {
                    locale: resolved.locale.to_string(),
                    key: key.to_string(),
                    category,
                })?;
        let mut values = values.clone();
        values.insert("count".to_string(), count.to_string());
        substitute(template, &values, key)
    }

    /// Render a plural message when only `{count}` is required.
    pub fn plural(
        &self,
        requested_locale: &str,
        key: &str,
        count: u64,
    ) -> Result<String, LocalizationError> {
        self.render_plural(requested_locale, key, count, &BTreeMap::new())
    }
}

/// Stable keys are lowercase dot-separated snake_case segments, for example
/// `dialogue.mara.greeting` or `hud.quest.progress.haul_ore_vexa.hand_over`.
pub fn is_valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.split('.').all(|segment| {
            let mut chars = segment.chars();
            chars.next().is_some_and(|c| c.is_ascii_lowercase())
                && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        })
}

/// Validate the BCP 47-shaped tags accepted by this small core. Canonical
/// casing is the content loader's responsibility; lookup itself is exact.
pub fn is_valid_locale(locale: &str) -> bool {
    let mut subtags = locale.split('-');
    let Some(language) = subtags.next() else {
        return false;
    };
    (2..=8).contains(&language.len())
        && language.bytes().all(|b| b.is_ascii_alphabetic())
        && subtags.all(|subtag| {
            (1..=8).contains(&subtag.len()) && subtag.bytes().all(|b| b.is_ascii_alphanumeric())
        })
}

/// Select a plural category for a non-negative integer count. The supplied
/// locale, rather than the originally requested locale, is passed by the
/// resolver so fallback entries retain the supplying table's rules.
pub fn plural_category(locale: &str, count: u64) -> PluralCategory {
    if language_is(locale, "pl") {
        polish_plural_category(count)
    } else if language_is(locale, "fr") {
        if count <= 1 {
            PluralCategory::One
        } else {
            PluralCategory::Other
        }
    } else if count == 1 {
        PluralCategory::One
    } else {
        PluralCategory::Other
    }
}

fn polish_plural_category(count: u64) -> PluralCategory {
    if count == 1 {
        return PluralCategory::One;
    }
    let last_digit = count % 10;
    let last_two_digits = count % 100;
    if (2..=4).contains(&last_digit) && !(12..=14).contains(&last_two_digits) {
        PluralCategory::Few
    } else if last_digit == 0
        || last_digit == 1
        || (5..=9).contains(&last_digit)
        || (12..=14).contains(&last_two_digits)
    {
        PluralCategory::Many
    } else {
        PluralCategory::Other
    }
}

fn fallback_locales(requested_locale: &str) -> Vec<&str> {
    let mut locales = vec![requested_locale];
    let language = primary_language(requested_locale);
    if language != requested_locale && !locales.contains(&language) {
        locales.push(language);
    }
    if !locales.contains(&BASE_LOCALE) {
        locales.push(BASE_LOCALE);
    }
    locales
}

fn primary_language(locale: &str) -> &str {
    locale.split('-').next().unwrap_or(locale)
}

fn language_is(locale: &str, language: &str) -> bool {
    primary_language(locale).eq_ignore_ascii_case(language)
}

fn required_plural_categories(locale: &str) -> &'static [PluralCategory] {
    if language_is(locale, "pl") {
        &[
            PluralCategory::One,
            PluralCategory::Few,
            PluralCategory::Many,
            PluralCategory::Other,
        ]
    } else {
        &[PluralCategory::One, PluralCategory::Other]
    }
}

fn validate_plural(
    locale: &str,
    key: &str,
    forms: &BTreeMap<PluralCategory, String>,
) -> Result<(), LocalizationError> {
    if !forms.contains_key(&PluralCategory::Other) {
        return Err(LocalizationError::InvalidPlural {
            locale: locale.to_string(),
            key: key.to_string(),
            reason: "the 'other' category is required".to_string(),
        });
    }
    for category in required_plural_categories(locale) {
        if !forms.contains_key(category) {
            return Err(LocalizationError::InvalidPlural {
                locale: locale.to_string(),
                key: key.to_string(),
                reason: format!("the '{category}' category is required"),
            });
        }
    }
    Ok(())
}

fn substitute(
    template: &str,
    values: &BTreeMap<String, String>,
    key: &str,
) -> Result<String, LocalizationError> {
    let mut rendered = String::with_capacity(template.len());
    let mut remaining = template;

    while !remaining.is_empty() {
        let Some(open) = remaining.find('{') else {
            if remaining.contains('}') {
                return Err(LocalizationError::InvalidPlaceholder {
                    key: key.to_string(),
                    placeholder: remaining.to_string(),
                });
            }
            rendered.push_str(remaining);
            break;
        };
        if remaining[..open].contains('}') {
            return Err(LocalizationError::InvalidPlaceholder {
                key: key.to_string(),
                placeholder: remaining[..open].to_string(),
            });
        }
        rendered.push_str(&remaining[..open]);

        let after_open = &remaining[open + 1..];
        let Some(close) = after_open.find('}') else {
            return Err(LocalizationError::InvalidPlaceholder {
                key: key.to_string(),
                placeholder: after_open.to_string(),
            });
        };
        let name = &after_open[..close];
        if !is_valid_placeholder(name) {
            return Err(LocalizationError::InvalidPlaceholder {
                key: key.to_string(),
                placeholder: name.to_string(),
            });
        }
        let value = values
            .get(name)
            .ok_or_else(|| LocalizationError::MissingValue {
                key: key.to_string(),
                placeholder: name.to_string(),
            })?;
        rendered.push_str(value);
        remaining = &after_open[close + 1..];
    }

    Ok(rendered)
}

fn is_valid_placeholder(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn forms(entries: &[(PluralCategory, &str)]) -> BTreeMap<PluralCategory, String> {
        entries
            .iter()
            .map(|(category, text)| (*category, (*text).to_string()))
            .collect()
    }

    #[test]
    fn fallback_is_exact_then_language_then_english_per_key() {
        let mut strings = Localization::new();
        strings
            .insert_text("en", "dialogue.mara.greeting", "Hello")
            .unwrap();
        strings
            .insert_text("en", "hud.status.docked", "Docked")
            .unwrap();
        strings
            .insert_text("en", "hud.common.close", "Close")
            .unwrap();
        strings
            .insert_text("fr", "dialogue.mara.greeting", "Bonjour")
            .unwrap();
        strings
            .insert_text("fr-CA", "hud.status.docked", "Arrimé")
            .unwrap();

        let exact = strings.resolve("fr-CA", "hud.status.docked").unwrap();
        assert_eq!(exact.locale, "fr-CA");
        assert_eq!(
            strings.text("fr-CA", "hud.status.docked").unwrap(),
            "Arrimé"
        );

        let language = strings.resolve("fr-CA", "dialogue.mara.greeting").unwrap();
        assert_eq!(language.locale, "fr");
        assert_eq!(
            strings.text("fr-CA", "dialogue.mara.greeting").unwrap(),
            "Bonjour"
        );

        let english = strings.resolve("fr-CA", "hud.common.close").unwrap();
        assert_eq!(english.locale, "en");
        assert_eq!(strings.text("fr-CA", "hud.common.close").unwrap(), "Close");
        assert_eq!(strings.text("de-DE", "hud.common.close").unwrap(), "Close");
    }

    #[test]
    fn english_plural_categories_and_count_substitution() {
        let mut strings = Localization::new();
        strings
            .insert_plural(
                "en",
                "hud.quest.progress.hand_over",
                forms(&[
                    (PluralCategory::One, "{count} ore remains to be delivered"),
                    (PluralCategory::Other, "{count} ore remain to be delivered"),
                ]),
            )
            .unwrap();

        for (count, expected) in [
            (0, "0 ore remain to be delivered"),
            (1, "1 ore remains to be delivered"),
            (2, "2 ore remain to be delivered"),
            (21, "21 ore remain to be delivered"),
        ] {
            assert_eq!(
                strings
                    .plural("en", "hud.quest.progress.hand_over", count)
                    .unwrap(),
                expected
            );
        }
    }

    #[test]
    fn polish_plural_rules_are_locale_specific() {
        let mut strings = Localization::new();
        strings
            .insert_plural(
                "pl",
                "hud.quest.progress.hand_over",
                forms(&[
                    (PluralCategory::One, "{count} ruda"),
                    (PluralCategory::Few, "{count} rudy"),
                    (PluralCategory::Many, "{count} rud"),
                    (PluralCategory::Other, "{count} rudy"),
                ]),
            )
            .unwrap();

        for (count, expected) in [(1, "1 ruda"), (2, "2 rudy"), (5, "5 rud"), (22, "22 rudy")] {
            assert_eq!(
                strings
                    .plural("pl", "hud.quest.progress.hand_over", count)
                    .unwrap(),
                expected
            );
        }
    }

    #[test]
    fn plural_fallback_uses_the_supplied_tables_rules() {
        let mut strings = Localization::new();
        strings
            .insert_plural(
                "en",
                "hud.quest.progress.hand_over",
                forms(&[
                    (PluralCategory::One, "{count} ore remains"),
                    (PluralCategory::Other, "{count} ore remain"),
                ]),
            )
            .unwrap();

        let resolved = strings
            .resolve("pl-CA", "hud.quest.progress.hand_over")
            .unwrap();
        assert_eq!(resolved.locale, "en");
        assert_eq!(
            strings
                .plural("pl-CA", "hud.quest.progress.hand_over", 2)
                .unwrap(),
            "2 ore remain"
        );
        assert_eq!(
            strings
                .plural("pl-CA", "hud.quest.progress.hand_over", 1)
                .unwrap(),
            "1 ore remains"
        );
    }

    #[test]
    fn stable_keys_and_placeholder_values_are_validated() {
        let mut strings = Localization::new();
        assert!(strings.insert_text("en", "Dialogue.Bad", "bad").is_err());
        strings
            .insert_text("en", "hud.common.greeting", "Hello {name}")
            .unwrap();

        let values = BTreeMap::from([("name".to_string(), "Mara".to_string())]);
        assert_eq!(
            strings
                .render("en", "hud.common.greeting", &values)
                .unwrap(),
            "Hello Mara"
        );
        assert!(strings.text("en", "hud.common.greeting").is_err());
    }
}
