// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! A project as one file, to keep or to take to another computer: a zip of
//! the project's folder with every file its edit uses under `media/`, and
//! the document naming them from there. Unpacked anywhere, the folder opens
//! as any project does; see [`settle`].

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

use meatika_doc::model::{MediaId, Model};
use meatika_doc::{Document, Origin};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::{projects, session};

/// The folder in the package its media is in.
const MEDIA: &str = "media";

/// Writes the project in the folder `project` to `to`, and answers with how
/// many of its files were not there to go in. Written beside `to` and moved
/// into place, so a package cut short is never taken for a whole one.
pub fn export(project: &Path, to: &Path) -> Result<usize, String> {
    let manifest = projects::manifest_path(project);
    let bytes = std::fs::read(&manifest)
        .map_err(|error| format!("could not read {}: {error}", manifest.display()))?;
    let document = session::read_document(project)?;
    if document.is_none()
        && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes)
        && !projects::is_settings_only(&value)
    {
        return Err("open this project once, so it is saved in this version's form".to_owned());
    }
    let info = projects::open(&project.to_string_lossy())?;

    let mut part = to.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    let written = write(project, &projects::folder_name(&info.name), &bytes, document, &part)
        .and_then(|missing| {
            std::fs::rename(&part, to)
                .map_err(|error| format!("could not write {}: {error}", to.display()))?;
            Ok(missing)
        });
    if written.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    written
}

fn write(
    project: &Path,
    folder: &str,
    manifest: &[u8],
    document: Option<Document<Model>>,
    part: &Path,
) -> Result<usize, String> {
    let failed = |error: &dyn std::fmt::Display| format!("could not write the package: {error}");
    let file = File::create(part).map_err(|error| failed(&error))?;
    let mut zip = ZipWriter::new(BufWriter::new(file));
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .large_file(true);

    zip.start_file(format!("{folder}/meatika.json"), options)
        .map_err(|error| failed(&error))?;
    zip.write_all(manifest).map_err(|error| failed(&error))?;

    let mut missing = 0;
    if let Some(document) = document {
        let (packed, files, gone) = pack(document, project)?;
        missing = gone;
        let name = session::document_path(Path::new(folder));
        zip.start_file(name.to_string_lossy().replace('\\', "/"), options)
            .map_err(|error| failed(&error))?;
        zip.write_all(meatika_doc::file::write(&packed).as_bytes())
            .map_err(|error| failed(&error))?;
        for (name, source) in files {
            zip.start_file(format!("{folder}/{name}"), options)
                .map_err(|error| failed(&error))?;
            let mut source_file = File::open(&source)
                .map(BufReader::new)
                .map_err(|error| format!("could not read {}: {error}", source.display()))?;
            std::io::copy(&mut source_file, &mut zip).map_err(|error| failed(&error))?;
        }
    }
    let mut out = zip.finish().map_err(|error| failed(&error))?;
    out.flush().map_err(|error| failed(&error))?;
    Ok(missing)
}

/// The document with each file it uses named under `media/`, those files,
/// and how many were not there: their paths are left as they were.
#[allow(clippy::type_complexity)]
fn pack(
    document: Document<Model>,
    project: &Path,
) -> Result<(Document<Model>, Vec<(String, PathBuf)>, usize), String> {
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    let mut missing: BTreeSet<String> = BTreeSet::new();
    let mut take = |id: &str, path: &str| -> Option<String> {
        if path.is_empty() {
            return None;
        }
        // Joined to an absolute path, the project's folder drops away.
        let source = project.join(path);
        if !source.is_file() {
            missing.insert(path.to_owned());
            return None;
        }
        if let Some((name, _)) = files.iter().find(|(_, held)| *held == source) {
            return Some(name.clone());
        }
        let base = source
            .file_name()
            .and_then(|name| name.to_str())
            .map_or_else(|| "file".to_owned(), projects::folder_name);
        let name = format!("{MEDIA}/{}-{base}", projects::folder_name(id));
        files.push((name.clone(), source));
        Some(name)
    };
    let mut draft = document.begin("Pack project", Origin(0));
    let ids: Vec<MediaId> = draft.media.ids().collect();
    for id in ids {
        let path = draft.media.get(id).map(|item| item.path.clone()).unwrap_or_default();
        if let Some(path) = take(&id.to_string(), &path) {
            draft
                .media
                .update(id, |item| item.path = path)
                .map_err(|error| error.to_string())?;
        }
    }
    let mut fonts = draft.fonts.clone();
    for (index, font) in fonts.iter_mut().enumerate() {
        if let Some(path) = take(&format!("font{index}"), &font.path) {
            font.path = path;
        }
    }
    draft.fonts = fonts;
    let packed = draft
        .commit()
        .map_err(|error| format!("the project could not be packed: {error}"))?
        .into_document();
    Ok((packed, files, missing.len()))
}

/// The document of a project unpacked at `root`: a file named from the
/// project's folder is named by where it is now. Any other document is
/// given back as it was.
pub(crate) fn settle(document: Document<Model>, root: &Path) -> Document<Model> {
    let here = |path: &str| -> Option<String> {
        if path.is_empty() || Path::new(path).is_absolute() {
            return None;
        }
        let file = root.join(path);
        file.is_file().then(|| file.to_string_lossy().into_owned())
    };
    let moved: Vec<(MediaId, String)> = document
        .media
        .iter()
        .filter_map(|(id, item)| Some((id, here(&item.path)?)))
        .collect();
    let mut fonts = document.fonts.clone();
    let mut fonts_moved = false;
    for font in fonts.iter_mut() {
        if let Some(path) = here(&font.path) {
            font.path = path;
            fonts_moved = true;
        }
    }
    if moved.is_empty() && !fonts_moved {
        return document;
    }
    let as_it_was = document.clone();
    let mut draft = document.begin("Unpack project", Origin(0));
    for (id, path) in moved {
        if draft.media.update(id, |item| item.path = path).is_err() {
            return as_it_was;
        }
    }
    draft.fonts = fonts;
    draft
        .commit()
        .map_or(as_it_was, |commit| commit.into_document())
}

#[cfg(test)]
mod tests {
    use super::*;
    use meatika_doc::commands::{self, Command};
    use meatika_doc::model::{Media, MediaKind};

    /// A project packed, unpacked somewhere else and opened there plays its
    /// own copy of its media.
    #[test]
    fn a_package_opens_where_it_is_unpacked() {
        let place = std::env::temp_dir().join(format!("meatika-package-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&place);
        std::fs::create_dir_all(&place).unwrap();
        let film = place.join("film.mp4");
        std::fs::write(&film, b"a film").unwrap();
        let made = projects::create(
            &place.to_string_lossy(), "Trip", 1920, 1080, 30, 1, [0, 0, 0, 255],
        )
        .unwrap();
        let root = PathBuf::from(&made.path);
        let mut document = Document::<Model>::new();
        for (name, path) in [
            ("film", film.to_string_lossy().into_owned()),
            ("gone", place.join("gone.mp4").to_string_lossy().into_owned()),
        ] {
            let media = Media {
                path,
                name: name.to_owned(),
                kind: MediaKind::Video,
                ..Media::default()
            };
            document = commands::made(&document, &Command::AddMedia { media })
                .unwrap()
                .0;
        }
        meatika_doc::save::save_document(&session::document_path(&root), &document).unwrap();

        let to = place.join("Trip.zip");
        assert_eq!(export(&root, &to), Ok(1), "the one not there is counted");
        std::fs::remove_file(&film).unwrap();

        let out = place.join("elsewhere");
        zip::ZipArchive::new(File::open(&to).unwrap()).unwrap().extract(&out).unwrap();
        let folder = out.join("Trip");
        let info = projects::open(&folder.to_string_lossy()).unwrap();
        assert_eq!(info.name, "Trip");
        let opened = session::Session::open_info(&info).unwrap();
        let document = opened.document();
        let (_, item) = document
            .media
            .iter()
            .find(|(_, item)| item.name == "film")
            .unwrap();
        assert!(Path::new(&item.path).starts_with(&folder));
        assert_eq!(std::fs::read(&item.path).unwrap(), b"a film");
        std::fs::remove_dir_all(&place).unwrap();
    }
}
