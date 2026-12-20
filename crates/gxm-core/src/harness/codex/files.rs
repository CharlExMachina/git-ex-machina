use std::path::Path;

use serde_json::Value;

use crate::harness::{Change, FileEdit};

pub(super) fn preview(item: &Value, cwd: &Path) -> String {
    changes(item, cwd)
        .map(|(file, patch)| format!("Change files: {} {}\n{patch}", file.change.word(), file.path))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The files a change item touches, as the session's folder names them.
pub(super) fn changes<'a>(item: &'a Value, cwd: &'a Path) -> impl Iterator<Item = (FileEdit, &'a str)> {
    item["changes"].as_array().into_iter().flatten().filter_map(move |c| {
        let change = match c["kind"]["type"].as_str()? {
            "add" => Change::Added,
            "delete" => Change::Deleted,
            _ => Change::Modified,
        };
        // A move is where the file is now.
        let path = c["kind"]["move_path"].as_str().or(c["path"].as_str())?;
        let path = Path::new(path).strip_prefix(cwd).map_or_else(|_| path.to_owned(), |p| p.display().to_string());
        Some((FileEdit { path, change }, c["diff"].as_str().unwrap_or_default()))
    })
}
