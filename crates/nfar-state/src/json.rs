//! The state file's text. Reading takes what it understands: unknown fields are
//! ignored, and an entry that makes no sense is left out on its own.

use crate::PanelMemory;
use crate::data::{Data, MAX_COMMANDS, MAX_RANK_SUM, MAX_TRUSTED, Trusted, Visited};
use nfar_core::{SortMode, ViewMode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

const SORTS: [(SortMode, &str); 5] = [
    (SortMode::Name, "name"),
    (SortMode::Extension, "extension"),
    (SortMode::Modified, "modified"),
    (SortMode::Size, "size"),
    (SortMode::Unsorted, "unsorted"),
];
const VIEWS: [(ViewMode, &str); 3] =
    [(ViewMode::Brief, "brief"), (ViewMode::Medium, "medium"), (ViewMode::Full, "full")];

/// A path as a plain string where it is one, and else as the system's own units.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum StoredPath {
    Text(String),
    Bytes { bytes: Vec<u8> },
    Wide { wide: Vec<u16> },
}

#[cfg(unix)]
mod raw {
    use super::StoredPath;
    use std::ffi::{OsStr, OsString};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};

    pub fn encode(name: &OsStr) -> StoredPath {
        StoredPath::Bytes { bytes: name.as_bytes().to_vec() }
    }

    pub fn decode(stored: StoredPath) -> Option<OsString> {
        match stored {
            StoredPath::Text(text) => Some(text.into()),
            StoredPath::Bytes { bytes } => Some(OsString::from_vec(bytes)),
            StoredPath::Wide { .. } => None,
        }
    }
}

#[cfg(windows)]
mod raw {
    use super::StoredPath;
    use std::ffi::{OsStr, OsString};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    pub fn encode(name: &OsStr) -> StoredPath {
        StoredPath::Wide { wide: name.encode_wide().collect() }
    }

    pub fn decode(stored: StoredPath) -> Option<OsString> {
        match stored {
            StoredPath::Text(text) => Some(text.into()),
            StoredPath::Wide { wide } => Some(OsString::from_wide(&wide)),
            StoredPath::Bytes { .. } => None,
        }
    }
}

pub fn write_path(path: &Path) -> Value {
    let name: &OsStr = path.as_os_str();
    let stored = match name.to_str() {
        Some(text) => StoredPath::Text(text.to_owned()),
        None => raw::encode(name),
    };
    json!(stored)
}

pub fn read_path(value: &Value) -> Option<PathBuf> {
    let stored = StoredPath::deserialize(value).ok()?;
    raw::decode(stored).map(|name: OsString| name.into())
}

pub fn write(data: &Data) -> Vec<u8> {
    let visited: Vec<Value> = data
        .visited
        .iter()
        .map(|v| json!({ "path": write_path(&v.path), "rank": v.rank, "time": v.time }))
        .collect();
    let trusted: Vec<Value> = data
        .trusted
        .iter()
        .map(|t| json!({ "path": write_path(&t.path), "sha256": t.sha256 }))
        .collect();
    let bookmarks: Vec<Value> = data.bookmarks.iter().map(|p| write_path(p)).collect();
    let panels = data.panels.as_ref().map(|p| p.iter().map(write_panel).collect::<Vec<_>>());
    let all = json!({
        "panels": panels,
        "commands": data.commands,
        "bookmarks": bookmarks,
        "visited": visited,
        "trusted": trusted,
    });
    all.to_string().into_bytes()
}

/// `None` when the whole file makes no sense.
pub fn read(text: &[u8]) -> Option<Data> {
    let all: Value = serde_json::from_slice(text).ok()?;
    let all = all.as_object()?;
    let list = |key| all.get(key).and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    let commands: Vec<String> =
        list("commands").iter().filter_map(Value::as_str).map(str::to_owned).collect();
    let excess = commands.len().saturating_sub(MAX_COMMANDS);
    let trusted: Vec<Trusted> = list("trusted").iter().filter_map(read_trusted).collect();
    let untrusted = trusted.len().saturating_sub(MAX_TRUSTED);
    Some(Data {
        panels: read_panels(list("panels")),
        commands: commands[excess..].to_vec(),
        bookmarks: list("bookmarks").iter().filter_map(read_path).collect(),
        visited: list("visited").iter().filter_map(read_visited).collect(),
        trusted: trusted[untrusted..].to_vec(),
    })
}

fn read_visited(value: &Value) -> Option<Visited> {
    let path = read_path(value.get("path")?)?;
    let rank = value.get("rank").and_then(Value::as_f64).unwrap_or(1.0);
    let time = value.get("time").and_then(Value::as_u64).unwrap_or(0);
    // A rank edited out of all proportion would age everything else away.
    Some(Visited { path, rank: rank.clamp(0.0, MAX_RANK_SUM), time })
}

fn read_trusted(value: &Value) -> Option<Trusted> {
    let path = read_path(value.get("path")?)?;
    let sha256 = value.get("sha256")?.as_str()?.to_owned();
    Some(Trusted { path, sha256 })
}

fn read_panels(panels: &[Value]) -> Option<[PanelMemory; 2]> {
    match panels {
        [left, right, ..] => Some([read_panel(left)?, read_panel(right)?]),
        _ => None,
    }
}

fn write_panel(panel: &PanelMemory) -> Value {
    json!({
        "dir": write_path(&panel.dir),
        "sort": name_of(&SORTS, panel.sort),
        "reverse": panel.reverse,
        "view": name_of(&VIEWS, panel.view),
    })
}

fn read_panel(value: &Value) -> Option<PanelMemory> {
    Some(PanelMemory {
        dir: read_path(value.get("dir")?)?,
        sort: named(&SORTS, value.get("sort")),
        reverse: value.get("reverse").and_then(Value::as_bool).unwrap_or_default(),
        view: named(&VIEWS, value.get("view")),
    })
}

fn name_of<T: PartialEq + Copy>(names: &[(T, &'static str)], mode: T) -> Option<&'static str> {
    names.iter().find(|(m, _)| *m == mode).map(|&(_, name)| name)
}

fn named<T: Copy + Default>(names: &[(T, &str)], value: Option<&Value>) -> T {
    let wanted = value.and_then(Value::as_str);
    names.iter().find(|(_, name)| Some(*name) == wanted).map(|&(m, _)| m).unwrap_or_default()
}
