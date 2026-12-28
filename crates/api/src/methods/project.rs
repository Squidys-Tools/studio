//! `project.list`: the films and copies under the root, so a client can offer them without
//! knowing the project's layout or reading its disk.

use crate::registry::{Ctx, Failure, NoParams, Registry};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// Directories that hold no films or copies of the project's own. Hidden ones are skipped too.
const SKIP: [&str; 3] = ["node_modules", "target", "vendor"];

/// How far below the root to look.
const DEPTH: usize = 8;

const FILM: &str = ".film.json";

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct FilmItem {
    /// Relative to the root, as every `film` param takes it.
    pub path: String,
    pub title: String,
    /// Seconds; 0 when the film does not load.
    pub duration: f64,
    /// The copy the film is named after, to give `stage.frame` and `render.start` as `twin`:
    /// `copies/inkling/index.html` for `inkling.film.json` and `inkling-rain.film.json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy: Option<String>,
    /// Why the film does not load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct CopyItem {
    /// Its HTML, relative to the root.
    pub path: String,
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ProjectList {
    /// One line per film, then one per copy.
    pub text: String,
    /// The project directory, absolute. Paths in results are relative to it.
    pub root: String,
    /// Every `*.film.json`, by path.
    pub films: Vec<FilmItem>,
    /// Every `copies/<name>.html` and `copies/<name>/index.html`, by path.
    pub copies: Vec<CopyItem>,
}

/// The copy's name if `path` is one: an HTML file in a `copies` directory, or the
/// `index.html` of a directory in one.
fn copy_name(path: &Path) -> Option<String> {
    let in_copies = |p: &Path| p.parent()?.file_name().filter(|n| *n == "copies").map(drop);
    if path.extension()? != "html" {
        return None;
    }
    let named = match path.file_name()? == "index.html" {
        true => path.parent()?,
        false => path,
    };
    in_copies(named)?;
    let name = if named == path { named.file_stem() } else { named.file_name() };
    Some(name?.to_string_lossy().into_owned())
}

/// Every file under `dir`, without following links, which could lead out of the root or
/// around in a circle. A directory that cannot be read is passed over.
fn walk(dir: &Path, depth: usize, found: &mut dyn FnMut(PathBuf)) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        match entry.file_type() {
            Ok(t) if t.is_file() => found(entry.path()),
            Ok(t) if t.is_dir() && depth > 0 => {
                if !name.starts_with('.') && !SKIP.contains(&&*name) {
                    walk(&entry.path(), depth - 1, found);
                }
            }
            _ => {}
        }
    }
}

/// The copy a film called `stem` is named after: its whole name or, for a variant, the
/// longest part of it before a `-`.
fn copy_for(stem: &str, copies: &[CopyItem]) -> Option<String> {
    let names = |c: &&CopyItem| {
        stem.strip_prefix(c.name.as_str()).is_some_and(|r| r.is_empty() || r.starts_with('-'))
    };
    // Of two copies with one name, the first by path.
    let best = copies.iter().rev().filter(names).max_by_key(|c| c.name.len())?;
    Some(best.path.clone())
}

fn list(cx: &Ctx, _: NoParams) -> Result<ProjectList, Failure> {
    let session = cx.session;
    let (mut films, mut copies) = (Vec::new(), Vec::new());
    walk(session.root(), DEPTH, &mut |path| {
        let rel = session.film_name(&path);
        if rel.ends_with(FILM) {
            films.push(rel);
        } else if let Some(name) = copy_name(&path) {
            copies.push(CopyItem { path: rel, name });
        }
    });
    films.sort();
    copies.sort_by(|a, b| a.path.cmp(&b.path));

    let films: Vec<FilmItem> = films
        .into_iter()
        .map(|path| {
            let stem = path.rsplit('/').next().unwrap_or(&path).trim_end_matches(FILM).to_string();
            let copy = copy_for(&stem, &copies);
            let loaded = session.film(&path).map_err(|f| f.message).and_then(|(_, l)| {
                film::cli::need(&l.film)
                    .map(|f| (f.title.clone(), f.duration))
                    .map_err(|e| format!("{path}: {e}"))
            });
            match loaded {
                Ok((title, duration)) => FilmItem {
                    title: if title.is_empty() { stem } else { title },
                    path,
                    duration,
                    copy,
                    problem: None,
                },
                Err(e) => FilmItem { path, title: stem, duration: 0.0, copy, problem: Some(e) },
            }
        })
        .collect();

    let mut text = String::new();
    for f in &films {
        match &f.problem {
            None => writeln!(text, "film {} {}s \"{}\"", f.path, f.duration, f.title),
            Some(p) => writeln!(text, "film {} does not load: {p}", f.path),
        }
        .unwrap();
    }
    for c in &copies {
        writeln!(text, "copy {}", c.path).unwrap();
    }
    if text.is_empty() {
        text.push_str("no films or copies\n");
    }
    let root = std::path::absolute(session.root()).unwrap_or_else(|_| session.root().into());
    Ok(ProjectList { text, root: root.to_string_lossy().into_owned(), films, copies })
}

pub fn add(r: &mut Registry) {
    r.add(
        "project.list",
        "the films and copies under the root",
        list,
    );
}
