//! `ScriptAsset`: a plain-text asset type for `.rhai` scripts.
//!
//! Bevy 0.20.1 ships no generic text-file asset (`bevy_text::Text` is a UI
//! component, not a loadable asset), so this crate registers its own
//! minimal [`AssetLoader`] for the `.rhai` extension. Loading is just
//! "read bytes, decode UTF-8"; all validation happens later, at compile
//! time in the registry, so a broken edit never breaks the asset pipeline
//! or the game loop.

use bevy::asset::io::Reader;
use bevy::asset::{Asset, AssetLoader, LoadContext};
use bevy::prelude::TypePath;
use bevy::reflect::Reflect;
use thiserror::Error;

/// A `.rhai` script loaded from the asset tree, as raw source text.
#[derive(Asset, Reflect, Debug, Clone, Default)]
pub struct ScriptAsset {
    /// The script source, decoded as UTF-8.
    pub source: String,
}

/// Loads `.rhai` files as [`ScriptAsset`]s.
#[derive(Debug, Default, TypePath)]
pub struct ScriptLoader;

#[derive(Debug, Error)]
pub enum ScriptLoaderError {
    #[error("failed to read script file: {0}")]
    Io(#[from] std::io::Error),
    #[error("script file is not valid UTF-8: {0}")]
    Utf8(#[from] std::string::FromUtf8Error),
}

impl AssetLoader for ScriptLoader {
    type Asset = ScriptAsset;
    type Settings = ();
    type Error = ScriptLoaderError;

    fn extensions(&self) -> &[&str] {
        &["rhai"]
    }

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &Self::Settings,
        _load_context: &mut LoadContext<'_>,
    ) -> Result<Self::Asset, Self::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        Ok(ScriptAsset {
            source: String::from_utf8(bytes)?,
        })
    }
}
