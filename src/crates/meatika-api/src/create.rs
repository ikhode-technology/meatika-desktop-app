// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! What a caller makes rather than places: an effect, a look, a transition
//! or a motion graphic written as a shader; a caption style; a text style;
//! and the sound library it searches before it makes anything.
//!
//! Everything made is data in the user's own folders, in the same form a
//! person's imported package takes, so the window offers it at once and a
//! project that uses it opens the same way as one that uses a built-in.
//! Each is checked before it is kept - a shader parsed, stitched into the
//! host's contract and validated, a style read the way the app reads one -
//! and a made thing that fails says why, so the caller can mend it and try
//! again. Made things are named `ai.<name>`: never the built-ins' author,
//! and making one again under the same name replaces it.

use std::path::{Path, PathBuf};

use meatika_effects::{Catalogue, Package};
use serde_json::{Value, json};

use crate::{Api, ApiError};

/// The author of what is made here.
const AUTHOR: &str = "ai";

/// What `effects.create` may make.
const KINDS: &[&str] = &["effect", "filter", "transition"];

/// A text style's fields, each with the JSON type it must be: what the
/// Text page's preset files read.
const TEXT_FIELDS: &[(&str, &str)] = &[
    ("content", "string"),
    ("fontFamily", "string"),
    ("fontSize", "number"),
    ("fontWeight", "number"),
    ("italic", "bool"),
    ("textCase", "string"),
    ("underline", "bool"),
    ("strikethrough", "bool"),
    ("color", "colour"),
    ("align", "string"),
    ("opacity", "number"),
    ("strokeWidth", "number"),
    ("strokeColor", "colour"),
    ("shadow", "bool"),
    ("background", "colour"),
    ("backgroundRadius", "number"),
    ("backgroundPaddingX", "number"),
    ("backgroundPaddingY", "number"),
    ("lineHeight", "number"),
    ("tracking", "number"),
    ("wordSpacing", "number"),
    ("maxWidth", "number"),
    ("maxHeight", "number"),
];

/// A run's fields, likewise.
const RUN_FIELDS: &[(&str, &str)] = &[
    ("start", "number"),
    ("end", "number"),
    ("color", "colour"),
    ("fontWeight", "number"),
    ("italic", "bool"),
    ("underline", "bool"),
    ("strikethrough", "bool"),
    ("fontScale", "number"),
    ("strokeColor", "colour"),
];

/// `name` as the tail of an id: lower case, words joined by dashes.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-').to_owned();
    if out.is_empty() { "made".to_owned() } else { out }
}

/// `text` as a TOML basic string: JSON's escapes are TOML's.
fn quoted(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned())
}

fn number(value: f64) -> String {
    if value.is_finite() {
        format!("{value}")
    } else {
        "0".to_owned()
    }
}

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::invalid(message.into())
}

/// `#rgb`, `#rrggbb` or `#rrggbbaa`.
fn is_colour(text: &str) -> bool {
    let Some(hex) = text.strip_prefix('#') else {
        return false;
    };
    matches!(hex.len(), 3 | 6 | 8) && hex.chars().all(|c| c.is_ascii_hexdigit())
}

/// `folder` swapped in for whatever was at `target`: written beside it
/// first, so a reader never sees half a package.
fn put_folder(staged: &Path, target: &Path) -> Result<(), ApiError> {
    if target.exists() {
        std::fs::remove_dir_all(target).map_err(|error| {
            ApiError::failed(format!("could not replace {}: {error}", target.display()))
        })?;
    }
    std::fs::rename(staged, target).map_err(|error| {
        ApiError::failed(format!("could not keep {}: {error}", target.display()))
    })
}

/// A fresh folder to stage `id` in, beside where it will be kept. Its name
/// starts with a dot, which the package readers pass over.
fn staging(dir: &Path, id: &str) -> Result<PathBuf, ApiError> {
    std::fs::create_dir_all(dir)
        .map_err(|error| ApiError::failed(format!("could not create {}: {error}", dir.display())))?;
    let staged = dir.join(format!(".making-{id}-{}", std::process::id()));
    if staged.exists() {
        let _ = std::fs::remove_dir_all(&staged);
    }
    std::fs::create_dir_all(&staged).map_err(|error| {
        ApiError::failed(format!("could not create {}: {error}", staged.display()))
    })?;
    Ok(staged)
}

/// One knob of a made effect, as the caller describes it.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewParam {
    /// Its name in the shader's `struct Params` - a WGSL identifier, the
    /// field read as `params.<key>` (f32).
    pub key: String,
    /// What the inspector calls it.
    pub label: String,
    /// The least it may be.
    #[serde(default)]
    pub min: f64,
    /// The most it may be.
    #[serde(default = "one")]
    pub max: f64,
    /// What it starts at.
    #[serde(default)]
    pub default: f64,
    /// How far one nudge moves it; a hundredth of the range when absent.
    #[serde(default)]
    pub step: Option<f64>,
    /// What it is measured in ("%", "px", "°", "s"), shown after it.
    #[serde(default)]
    pub unit: String,
}

fn one() -> f64 {
    1.0
}

impl Api {
    /// `effects.create`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create_effect(
        &mut self,
        kind: &str,
        name: &str,
        description: &str,
        category: Option<&str>,
        params: &[NewParam],
        wgsl: &str,
        intensity: Option<&str>,
    ) -> Result<Value, ApiError> {
        if !KINDS.contains(&kind) {
            return Err(invalid(format!(
                "`kind` is one of {}: a motion graphic is an \"effect\" laid on an effect layer",
                KINDS.join(", ")
            )));
        }
        let name = name.trim();
        if name.is_empty() {
            return Err(invalid("an effect needs a `name`"));
        }
        if wgsl.trim().is_empty() {
            return Err(invalid("an effect needs its `wgsl`"));
        }
        let id = format!("{AUTHOR}.{}", slug(name));
        let mut toml = String::from("format = 2\n\n[effect]\n");
        toml += &format!("id = {}\n", quoted(&id));
        toml += &format!("name = {}\n", quoted(name));
        toml += &format!("kind = {}\n", quoted(kind));
        let category = category
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .unwrap_or("Made with AI");
        toml += &format!("category = {}\n", quoted(category));
        if !description.trim().is_empty() {
            toml += &format!("description = {}\n", quoted(description.trim()));
        }
        if let Some(intensity) = intensity.map(str::trim).filter(|k| !k.is_empty()) {
            toml += &format!("intensity = {}\n", quoted(intensity));
        }
        for param in params {
            let ok = !param.key.is_empty()
                && param.key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && !param.key.starts_with(|c: char| c.is_ascii_digit());
            if !ok {
                return Err(invalid(format!(
                    "the knob `{}` is not a WGSL name: letters, digits and _",
                    param.key
                )));
            }
            if param.min.partial_cmp(&param.max) != Some(std::cmp::Ordering::Less) {
                return Err(invalid(format!("the knob `{}`: `min` must be below `max`", param.key)));
            }
            let step = param
                .step
                .filter(|step| *step > 0.0)
                .unwrap_or((param.max - param.min) / 100.0);
            toml += "\n[[param]]\n";
            toml += &format!("key = {}\n", quoted(&param.key));
            toml += &format!(
                "label = {}\n",
                quoted(if param.label.trim().is_empty() { &param.key } else { param.label.trim() })
            );
            toml += &format!("min = {}\n", number(param.min));
            toml += &format!("max = {}\n", number(param.max));
            toml += &format!("default = {}\n", number(param.default.clamp(param.min, param.max)));
            toml += &format!("step = {}\n", number(step));
            if !param.unit.is_empty() {
                toml += &format!("unit = {}\n", quoted(&param.unit));
            }
        }
        if kind == "transition" {
            toml += "\n[transition]\nfallback = \"cross-fade\"\nxfade = \"fade\"\nentry = \"effect.wgsl\"\n";
        } else {
            toml += "\n[wgsl]\nentry = \"effect.wgsl\"\n";
        }

        let dir = self.dirs.effects();
        let staged = staging(&dir, &id)?;
        let written = std::fs::write(staged.join("effect.toml"), &toml)
            .and_then(|()| std::fs::write(staged.join("effect.wgsl"), wgsl));
        if let Err(error) = written {
            let _ = std::fs::remove_dir_all(&staged);
            return Err(ApiError::failed(format!("could not write the package: {error}")));
        }
        // Read back exactly as the window will read it: a shader that does
        // not compile against the contract is refused here, with the
        // compiler's words, not found later as a black frame.
        if let Err(error) = Package::from_folder(&staged) {
            let _ = std::fs::remove_dir_all(&staged);
            return Err(invalid(format!("the package does not load: {error}")));
        }
        let target = dir.join(&id);
        put_folder(&staged, &target)?;
        let refused = Catalogue::install(&dir, &meatika_host::packs::effects(&self.dirs));
        if let Some(error) = refused
            .all()
            .find(|error| error.to_string().contains(id.as_str()))
        {
            let _ = std::fs::remove_dir_all(&target);
            let _ = Catalogue::install(&dir, &meatika_host::packs::effects(&self.dirs));
            return Err(invalid(format!("the package does not load: {error}")));
        }
        Ok(json!({
            "id": id,
            "kind": kind,
            "name": name,
            "folder": target.display().to_string(),
            "use": match kind {
                "transition" => "edit.apply addTransition (transition_add) with this id",
                _ => "effect_layer_add over a span (a motion graphic or a look over everything \
                      below), or clip_update with an effect on one clip",
            },
        }))
    }

    /// `effects.source`: a package's manifest and shader, built in or made.
    pub(crate) fn effect_source(&self, id: &str) -> Result<Value, ApiError> {
        if let Some((manifest, shader)) = meatika_effects::builtin_source(id) {
            return Ok(json!({ "id": id, "manifest": manifest, "wgsl": shader, "builtin": true }));
        }
        let package = Catalogue::builtin()
            .get(id)
            .ok_or_else(|| ApiError::new(crate::ErrorCode::NotFound, format!("no effect `{id}`; effects_list names them")))?;
        let folder = package
            .folder
            .as_deref()
            .ok_or_else(|| ApiError::new(crate::ErrorCode::NotFound, format!("`{id}` has no files to read")))?;
        let read = |name: &str| std::fs::read_to_string(folder.join(name)).ok();
        Ok(json!({
            "id": id,
            "manifest": read("effect.toml"),
            "wgsl": read("effect.wgsl"),
            "builtin": false,
        }))
    }

    /// `captions.createStyle`: a `caption.toml` checked and kept.
    pub(crate) fn create_caption_style(&self, toml: &str) -> Result<Value, ApiError> {
        use meatika_host::caption_styles::CaptionPackage;
        let parsed = CaptionPackage::parse(toml, false)
            .map_err(|error| invalid(format!("the caption style does not read: {error}")))?;
        let id = parsed.id.clone();
        if meatika_host::caption_styles::builtins().iter().any(|style| style.id == id) {
            return Err(invalid(format!(
                "`{id}` is a built-in style's id; give yours an id of its own, \"{AUTHOR}.<name>\""
            )));
        }
        let dir = self.dirs.caption_styles();
        let folder_name = slug(&id.replace('.', "-"));
        let staged = staging(&dir, &folder_name)?;
        if let Err(error) = std::fs::write(staged.join("caption.toml"), toml) {
            let _ = std::fs::remove_dir_all(&staged);
            return Err(ApiError::failed(format!("could not write the style: {error}")));
        }
        if let Err(error) = CaptionPackage::from_folder(&staged) {
            let _ = std::fs::remove_dir_all(&staged);
            return Err(invalid(format!("the caption style does not load: {error}")));
        }
        let target = dir.join(&folder_name);
        put_folder(&staged, &target)?;
        Ok(json!({
            "id": id,
            "name": parsed.name("en"),
            "folder": target.display().to_string(),
            "use": "captions_place or captions_restyle with this style id",
        }))
    }

    /// `captions.styleSource`: a caption style's `caption.toml`.
    pub(crate) fn caption_style_source(&self, id: &str) -> Result<Value, ApiError> {
        if let Some(source) = meatika_host::caption_styles::builtin_source(id) {
            return Ok(json!({ "id": id, "toml": source, "builtin": true }));
        }
        let dir = self.dirs.caption_styles();
        let entries = std::fs::read_dir(&dir).map_err(|_| {
            ApiError::new(crate::ErrorCode::NotFound, format!("no caption style `{id}`; captions_styles names them"))
        })?;
        for entry in entries.flatten() {
            let file = entry.path().join("caption.toml");
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            if meatika_host::caption_styles::CaptionPackage::parse(&text, false)
                .is_ok_and(|style| style.id == id)
            {
                return Ok(json!({ "id": id, "toml": text, "builtin": false }));
            }
        }
        Err(ApiError::new(crate::ErrorCode::NotFound, format!(
            "no caption style `{id}`; captions_styles names them"
        )))
    }

    /// `text.createStyle`: a preset for the Text page.
    pub(crate) fn create_text_style(
        &self,
        name: &str,
        style: &Value,
        offset_y: Option<f64>,
        sample: Option<&str>,
        language: Option<&str>,
    ) -> Result<Value, ApiError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(invalid("a text style needs a `name`"));
        }
        let Some(style) = style.as_object() else {
            return Err(invalid("`style` is an object of a title's fields"));
        };
        let id = format!("{AUTHOR}.{}", slug(name));
        let mut toml = String::new();
        toml += &format!("id = {}\nname = {}\n", quoted(&id), quoted(name));
        if let Some(offset) = offset_y {
            toml += &format!("offsetY = {}\n", number(offset.clamp(-0.5, 0.5)));
        }
        if let Some(language) = language.map(str::trim).filter(|l| !l.is_empty()) {
            toml += &format!("language = {}\n", quoted(language));
        }
        if let Some(sample) = sample.map(str::trim).filter(|s| !s.is_empty()) {
            toml += &format!("sample = {}\n", quoted(sample));
        }
        toml += "\n[style]\n";
        toml += &fields(style, TEXT_FIELDS, "style")?;
        if let Some(runs) = style.get("runs") {
            let Some(runs) = runs.as_array() else {
                return Err(invalid("`style.runs` is a list"));
            };
            for run in runs {
                let Some(run) = run.as_object() else {
                    return Err(invalid("each of `style.runs` is an object"));
                };
                toml += "\n[[style.runs]]\n";
                toml += &fields(run, RUN_FIELDS, "style.runs")?;
            }
        }
        let dir = self.dirs.config.join("text-presets");
        let staged = staging(&dir, &id)?;
        if let Err(error) = std::fs::write(staged.join("preset.toml"), &toml) {
            let _ = std::fs::remove_dir_all(&staged);
            return Err(ApiError::failed(format!("could not write the style: {error}")));
        }
        let target = dir.join(&id);
        put_folder(&staged, &target)?;
        Ok(json!({
            "id": id,
            "name": name,
            "folder": target.display().to_string(),
            "use": "it is on the Text page now; title_add with the same fields places one",
        }))
    }

    /// `sounds.search`: the Meatika sound library, by words and category.
    pub(crate) fn search_sounds(
        &self,
        query: &str,
        category: Option<&str>,
        limit: Option<usize>,
    ) -> Result<Value, ApiError> {
        let catalogue = match meatika_host::sounds::cached_catalogue(&self.dirs) {
            Some(catalogue) => catalogue,
            None => meatika_host::sounds::fetch_catalogue(&self.dirs)
                .map_err(ApiError::failed)?
                .ok_or_else(|| ApiError::failed("the sound library lists nothing yet"))?,
        };
        let words: Vec<String> = query
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let limit = limit.unwrap_or(20).clamp(1, 100);
        let mut found: Vec<(usize, &meatika_host::sounds::Listed)> = catalogue
            .sounds
            .iter()
            .filter(|sound| {
                category.is_none_or(|category| sound.category.eq_ignore_ascii_case(category.trim()))
            })
            .filter_map(|sound| {
                let haystack = format!("{} {}", sound.name, sound.category).to_lowercase();
                let hits = words.iter().filter(|word| haystack.contains(word.as_str())).count();
                (words.is_empty() || hits > 0).then_some((hits, sound))
            })
            .collect();
        found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
        Ok(json!({
            "categories": catalogue.categories,
            "total": found.len(),
            "sounds": found
                .into_iter()
                .take(limit)
                .map(|(_, sound)| json!({
                    "id": sound.id,
                    "name": sound.name,
                    "category": sound.category,
                    "seconds": sound.duration,
                }))
                .collect::<Vec<_>>(),
        }))
    }

    /// `sounds.fetch`: one sound downloaded, its file's path.
    pub(crate) fn fetch_sound(&self, id: &str) -> Result<Value, ApiError> {
        let catalogue = match meatika_host::sounds::cached_catalogue(&self.dirs) {
            Some(catalogue) => catalogue,
            None => meatika_host::sounds::fetch_catalogue(&self.dirs)
                .map_err(ApiError::failed)?
                .ok_or_else(|| ApiError::failed("the sound library lists nothing yet"))?,
        };
        let sound = catalogue
            .get(id)
            .ok_or_else(|| ApiError::new(crate::ErrorCode::NotFound, format!("no sound `{id}`; sounds_search names them")))?;
        let stop = std::sync::atomic::AtomicBool::new(false);
        let path = meatika_host::sounds::fetch_sound(&self.dirs, sound, &stop, &mut |_, _| {})
            .map_err(|error| ApiError::failed(format!("could not download `{id}`: {error}")))?;
        Ok(json!({
            "id": sound.id,
            "name": sound.name,
            "seconds": sound.duration,
            "file": path.display().to_string(),
        }))
    }
}

/// `object`'s fields, each in `allowed` with the type it names, as TOML
/// lines; `runs` is left to the caller.
fn fields(
    object: &serde_json::Map<String, Value>,
    allowed: &[(&str, &str)],
    what: &str,
) -> Result<String, ApiError> {
    let mut out = String::new();
    for (key, value) in object {
        if key == "runs" && what == "style" {
            continue;
        }
        let Some((_, kind)) = allowed.iter().find(|(name, _)| name == key) else {
            let names: Vec<&str> = allowed.iter().map(|(name, _)| *name).collect();
            return Err(invalid(format!(
                "`{what}.{key}` is not a field; the fields are {}",
                names.join(", ")
            )));
        };
        let line = match (*kind, value) {
            ("number", Value::Number(n)) => number(n.as_f64().unwrap_or(0.0)),
            ("bool", Value::Bool(b)) => b.to_string(),
            ("string", Value::String(s)) => quoted(s),
            ("colour", Value::String(s)) if is_colour(s) => quoted(s),
            ("colour", _) => {
                return Err(invalid(format!("`{what}.{key}` is a colour, \"#rrggbb\"")));
            }
            _ => return Err(invalid(format!("`{what}.{key}` is a {kind}"))),
        };
        out += &format!("{key} = {line}\n");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_becomes_an_id_tail() {
        assert_eq!(slug("Neon Light Leaks!"), "neon-light-leaks");
        assert_eq!(slug("  "), "made");
        assert_eq!(slug("ផ្កា Glow"), "glow");
    }

    #[test]
    fn colours_are_hex() {
        assert!(is_colour("#ffd60a"));
        assert!(is_colour("#fff"));
        assert!(!is_colour("red"));
        assert!(!is_colour("#ggg"));
    }
}
