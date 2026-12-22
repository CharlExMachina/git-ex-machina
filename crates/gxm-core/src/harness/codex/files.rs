use std::path::Path;

use serde_json::Value;

use crate::harness::{Change, FileEdit};

/// What an approval of `item` agrees to: each file and its patch, and both ends of a move.
pub(super) fn preview(item: &Value, cwd: &Path) -> String {
    listed(item)
        .filter_map(|c| {
            let (path, patch) = (within(c["path"].as_str()?, cwd), c["diff"].as_str().unwrap_or_default());
            let what = match c["kind"]["move_path"].as_str() {
                Some(to) => format!("moved {path} → {}", within(to, cwd)),
                None => format!("{} {path}", change(c)?.word()),
            };
            Some(format!("Change files: {what}\n{patch}"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The files a change item touches, as the session's folder names them.
pub(super) fn changes(item: &Value, cwd: &Path) -> Vec<FileEdit> {
    listed(item)
        .filter_map(|c| {
            // A move is where the file is now.
            let path = c["kind"]["move_path"].as_str().or(c["path"].as_str())?;
            Some(FileEdit { path: within(path, cwd), change: change(c)? })
        })
        .collect()
}

fn listed(item: &Value) -> impl Iterator<Item = &Value> {
    item["changes"].as_array().into_iter().flatten()
}

fn change(c: &Value) -> Option<Change> {
    Some(match c["kind"]["type"].as_str()? {
        "add" => Change::Added,
        "delete" => Change::Deleted,
        _ => Change::Modified,
    })
}

fn within(path: &str, cwd: &Path) -> String {
    Path::new(path).strip_prefix(cwd).map_or_else(|_| path.to_owned(), |p| p.display().to_string())
}
