//! A conflicted file's text in the worktree: read and written as itself, never through a link,
//! and only when it's text the window can show without changing a byte it doesn't mean to.

use std::io::ErrorKind;
use std::path::Path;

use super::File;
use super::began::Marked;
use super::index::{self, Entry, LINK, SUBMODULE};
use super::markers;
use crate::env::Env;

/// The file at `path`, or None when there's none. A link isn't followed: that'd be another file.
pub fn read(env: &Env, dir: &Path, path: &str) -> Result<Option<String>, String> {
    let at = dir.join(path);
    env.off_ui_thread(&format_args!("reading {}", at.display()));
    match std::fs::symlink_metadata(&at) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{path}: {e}")),
        Ok(m) if !m.is_file() => return Err(format!("{path} isn't a file any more")),
        Ok(_) => {}
    }
    match std::fs::read_to_string(&at) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::InvalidData => Err(format!("{path} isn't UTF-8 text any more")),
        Err(e) => Err(format!("{path}: {e}")),
    }
}

/// Writes the file whole or not at all: beside it first, then moved into its place, with the
/// permissions it had.
pub fn write(env: &Env, dir: &Path, path: &str, text: &str) -> Result<(), String> {
    let at = dir.join(path);
    env.off_ui_thread(&format_args!("writing {}", at.display()));
    let said = |e: std::io::Error| format!("{path}: {e}");
    let had = match std::fs::symlink_metadata(&at) {
        Ok(m) if m.permissions().readonly() => return Err(format!("{path} is read-only")),
        Ok(m) => Some(m.permissions()),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(said(e)),
    };
    let name = at.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let beside = at.with_file_name(format!(".{name}.gxm"));
    let put = || {
        std::fs::write(&beside, text)?;
        if let Some(had) = had {
            std::fs::set_permissions(&beside, had)?;
        }
        std::fs::rename(&beside, &at)
    };
    put().map_err(|e| {
        std::fs::remove_file(&beside).ok();
        said(e)
    })
}

/// A conflicted path as the window can show it, or why it can't: `sides` are the common
/// ancestor's version, ours and theirs, and `base` is what's merged in (`main`).
pub fn shown(env: &Env, dir: &Path, path: &str, sides: &[Option<Entry>; 3], base: &str) -> Result<Marked, String> {
    if !index::nameable(path) {
        return Err("its name isn't UTF-8".to_owned());
    }
    let (ours, theirs) = match sides {
        [_, Some(ours), Some(theirs)] => (ours, theirs),
        [Some(_), None, Some(_)] => return Err(format!("this branch deleted it, {base} changed it")),
        [Some(_), Some(_), None] => return Err(format!("{base} deleted it, this branch changed it")),
        [None, Some(_), None] => return Err("this branch's name for a file both sides moved".to_owned()),
        [None, None, Some(_)] => return Err(format!("{base}'s name for a file both sides moved")),
        [_, None, None] => return Err("both sides moved or deleted it".to_owned()),
    };
    for side in [ours, theirs] {
        match side.mode.as_str() {
            LINK => return Err("it's a symbolic link".to_owned()),
            SUBMODULE => return Err("it's a submodule".to_owned()),
            _ => {}
        }
    }
    let mut bare = [false, false];
    for (i, side) in sides.iter().flatten().rev().enumerate() {
        let bytes = index::blob(env, dir, &side.oid)?;
        if bytes.contains(&0) {
            return Err("it's a binary file".to_owned());
        }
        let text = String::from_utf8(bytes).map_err(|_| "it isn't UTF-8 text".to_owned())?;
        // Such a line would be taken for git's own, and split the sides in the wrong place.
        if markers::has_lookalikes(&text) {
            return Err("it has lines of its own that look like conflict markers".to_owned());
        }
        // Theirs comes first, then ours.
        if let Some(b) = bare.get_mut(i) {
            *b = !text.is_empty() && !text.ends_with('\n');
        }
    }
    let text = read(env, dir, path)?.ok_or("it's not on disk")?;
    let [theirs, ours] = bare;
    let marked = Marked { path: path.to_owned(), text, bare: (ours, theirs) };
    if File::of(&marked).conflicts.is_empty() {
        return Err("git left no conflict markers in it".to_owned());
    }
    Ok(marked)
}
