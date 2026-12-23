//! Expands dropped paths into a flat, de-duplicated list of files for the queue.

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};

use omnimark_core::detect::{classify, refusal, FileKind};
use omnimark_core::{ErrorKind, Registry};
use serde::Serialize;
use walkdir::WalkDir;

const HEAD_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    pub path: String,
    pub name: String,
    pub kind: FileKind,
    pub size: u64,
    pub supported: bool,
    /// Why the file is not supported, where there is more to say than that.
    pub error: Option<FileError>,
}

/// Same shape as a failed command or conversion.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FileError {
    pub kind: ErrorKind,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectResult {
    pub entries: Vec<FileEntry>,
    pub truncated: bool,
    /// Files in dropped folders that no converter takes.
    pub skipped: usize,
}

fn read_head(path: &Path) -> Vec<u8> {
    let mut head = Vec::new();
    if let Ok(file) = std::fs::File::open(path) {
        let _ = file.take(HEAD_BYTES).read_to_end(&mut head);
    }
    head
}

fn entry_for(registry: &Registry, path: &Path) -> Option<FileEntry> {
    let size = std::fs::metadata(path).ok()?.len();
    let head = read_head(path);
    let supported = registry.accepts_any(path, &head);
    Some(FileEntry {
        path: path.display().to_string(),
        name: path.file_name()?.to_string_lossy().into_owned(),
        kind: classify(path, &head),
        size,
        supported,
        error: (!supported)
            .then(|| refusal(path, &head))
            .filter(|error| error.kind() != ErrorKind::Unsupported)
            .map(|error| FileError {
                kind: error.kind(),
                message: error.to_string(),
            }),
    })
}

fn is_hidden(name: &std::ffi::OsStr) -> bool {
    name.to_string_lossy().starts_with('.')
}

/// The files behind one dropped path, and whether they come from a folder. Folders are walked while
/// the list is read, so a huge one costs nothing past the limit.
fn candidates(root: &Path) -> Box<dyn Iterator<Item = (PathBuf, bool)>> {
    if !root.is_dir() {
        return Box::new(std::iter::once((root.to_path_buf(), false)));
    }
    Box::new(
        WalkDir::new(root)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|e| e.depth() == 0 || !is_hidden(e.file_name()))
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_file())
            .map(|e| (e.into_path(), true)),
    )
}

/// Explicit files are always listed (flagged when unsupported); folders contribute only
/// supported, non-hidden files, in name order, and count the others. Stops after `limit` entries.
pub fn inspect(registry: &Registry, paths: &[PathBuf], limit: usize) -> InspectResult {
    let mut result = InspectResult {
        entries: Vec::new(),
        truncated: false,
        skipped: 0,
    };
    let mut seen = HashSet::new();
    // Files dropped by name are always listed, also when their folder was dropped with them.
    let named: HashSet<&PathBuf> = paths.iter().collect();
    for (path, from_folder) in paths.iter().flat_map(|root| candidates(root)) {
        let from_folder = from_folder && !named.contains(&path);
        if !seen.insert(path.clone()) {
            continue;
        }
        let Some(entry) = entry_for(registry, &path) else {
            continue;
        };
        if from_folder && !entry.supported {
            result.skipped += 1;
            continue;
        }
        if result.entries.len() >= limit {
            result.truncated = true;
            break;
        }
        result.entries.push(entry);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use omnimark_core::formats::{default_registry, RegistryConfig};

    #[test]
    fn expands_folders_dedupes_and_flags_unsupported() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("a.txt"), "x").unwrap();
        std::fs::write(dir.path().join("sub/b.csv"), "a,b").unwrap();
        std::fs::write(dir.path().join("sub/c.mp3"), b"ID3\x04\0\0\0\0\0\0\0").unwrap();
        std::fs::write(dir.path().join("sub/d.jpg"), [0xFF, 0xD8, 0xFF, 0xE0]).unwrap();
        let registry = default_registry(&RegistryConfig::default());
        let a = dir.path().join("a.txt");
        let result = inspect(&registry, &[dir.path().to_path_buf(), a.clone()], 1000);
        assert!(!result.truncated);
        let names: Vec<_> = result
            .entries
            .iter()
            .map(|e| (e.name.as_str(), e.supported))
            .collect();
        assert_eq!(
            names,
            [
                ("a.txt", true),
                ("b.csv", true),
                ("c.mp3", true),
                ("d.jpg", true)
            ]
        );
        std::fs::write(dir.path().join("e.mp4"), b"\0\0\0\x18ftypmp42\0\0\0\0").unwrap();
        let single = inspect(&registry, &[dir.path().join("e.mp4")], 1000);
        assert_eq!(
            single.entries[0].kind,
            omnimark_core::detect::FileKind::Audio
        );
        assert!(!single.entries[0].supported);
        // Dropped together with its folder, the file is still listed with its reason.
        let video = dir.path().join("e.mp4");
        let both = inspect(&registry, &[dir.path().to_path_buf(), video.clone()], 1000);
        assert_eq!(both.skipped, 0);
        assert_eq!(both.entries.iter().filter(|e| !e.supported).count(), 1);
        let folder = inspect(&registry, &[dir.path().to_path_buf()], 1000);
        assert_eq!((folder.skipped, folder.entries.len()), (1, 4));
    }

    #[test]
    fn unsupported_audio_says_why() {
        let registry = default_registry(&RegistryConfig::default());
        let dir = tempfile::tempdir().unwrap();
        let amr = dir.path().join("call.amr");
        std::fs::write(&amr, b"#!AMR\n\x3c\0\0\0\0\0").unwrap();
        let audio = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/audio");
        let entries = inspect(&registry, &[amr, audio.join("opus.opus")], 1000).entries;
        assert!(!entries[0].supported);
        let error = serde_json::to_value(&entries[0].error).unwrap();
        assert_eq!(error["kind"], "unsupportedAudio");
        assert!(error["message"].as_str().unwrap().contains("MP3 or M4A"));
        assert!(entries[1].supported);
        assert_eq!(entries[1].error, None);
    }

    #[test]
    fn unsupported_files_in_a_folder_are_counted() {
        let dir = tempfile::tempdir().unwrap();
        for (name, bytes) in [
            ("a.txt", b"text".as_slice()),
            ("b.exe", b"MZ\0\0"),
            ("c.mp4", b"\0\0\0\x18ftypmp42\0\0\0\0"),
            (".hidden.exe", b"MZ\0\0"),
        ] {
            std::fs::write(dir.path().join(name), bytes).unwrap();
        }
        let registry = default_registry(&RegistryConfig::default());
        let folder = dir.path().to_path_buf();
        // Dropping the same folder twice does not count anything twice.
        let result = inspect(&registry, &[folder.clone(), folder], 1000);
        assert_eq!((result.entries.len(), result.skipped), (1, 2));
        // A file that was dropped itself is listed with its reason.
        let single = inspect(&registry, &[dir.path().join("c.mp4")], 1000);
        assert_eq!((single.entries.len(), single.skipped), (1, 0));
        let error = single.entries[0].error.as_ref().unwrap();
        assert_eq!(error.kind, ErrorKind::UnsupportedVideo);
    }

    #[test]
    fn folder_expansion_stops_at_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..5 {
            std::fs::write(dir.path().join(format!("{i}.txt")), "x").unwrap();
        }
        let registry = default_registry(&RegistryConfig::default());
        let result = inspect(&registry, &[dir.path().to_path_buf()], 3);
        assert_eq!(result.entries.len(), 3);
        assert!(result.truncated);
    }
}
