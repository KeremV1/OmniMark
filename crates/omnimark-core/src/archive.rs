//! Bounded ZIP reading for OOXML containers (zip-bomb protection).

use std::io::{Cursor, Read};

use zip::ZipArchive;

use crate::error::{ConvertError, Result};

pub const MAX_ENTRIES: usize = 10_000;
pub const MAX_TOTAL_UNCOMPRESSED: u64 = 1024 * 1024 * 1024;
/// Largest single entry that is decompressed; the declared size is never trusted beyond it.
pub const MAX_ENTRY_UNCOMPRESSED: u64 = 256 * 1024 * 1024;
/// Largest buffer that is reserved because an entry declares its size.
const MAX_RESERVED: u64 = 16 * 1024 * 1024;

pub struct Archive<'a> {
    zip: ZipArchive<Cursor<&'a [u8]>>,
    /// Bytes that may still be decompressed from this archive.
    budget: u64,
    /// Bytes one entry may decompress to.
    entry_limit: u64,
}

impl<'a> Archive<'a> {
    pub fn open(bytes: &'a [u8]) -> Result<Self> {
        let zip = ZipArchive::new(Cursor::new(bytes)).map_err(ConvertError::corrupt)?;
        if zip.len() > MAX_ENTRIES {
            return Err(ConvertError::Corrupt(format!(
                "archive has too many entries ({})",
                zip.len()
            )));
        }
        Ok(Self {
            zip,
            budget: MAX_TOTAL_UNCOMPRESSED,
            entry_limit: MAX_ENTRY_UNCOMPRESSED,
        })
    }

    /// Overrides the decompression budget (tests).
    pub fn with_budget(mut self, budget: u64) -> Self {
        self.budget = budget;
        self
    }

    /// Overrides the per-entry limit (tests).
    pub fn with_entry_limit(mut self, limit: u64) -> Self {
        self.entry_limit = limit;
        self
    }

    pub fn names(&self) -> Vec<String> {
        self.zip
            .file_names()
            .filter_map(|n| n.ok())
            .map(|n| n.into_owned())
            .collect()
    }

    pub fn contains(&self, name: &str) -> bool {
        self.zip.index_for_name(name).is_some()
    }

    /// Reads an entry by its forward-slash path; `Ok(None)` when it does not exist.
    pub fn read(&mut self, name: &str) -> Result<Option<Vec<u8>>> {
        let Some(index) = self.zip.index_for_name(name) else {
            return Ok(None);
        };
        self.read_index(index).map(Some)
    }

    /// Number of entries (folders included).
    pub fn len(&self) -> usize {
        self.zip.len()
    }

    pub fn is_empty(&self) -> bool {
        self.zip.len() == 0
    }

    /// Bytes one entry may decompress to.
    pub fn entry_limit(&self) -> u64 {
        self.entry_limit
    }

    /// Bytes that may still be decompressed from this archive.
    pub fn budget_left(&self) -> u64 {
        self.budget
    }

    /// Metadata of entry `index` without decompressing it.
    pub fn entry_info(&mut self, index: usize) -> Result<EntryInfo> {
        let file = self
            .zip
            .by_index_raw(index)
            .map_err(ConvertError::corrupt)?;
        Ok(EntryInfo {
            name: file.name().map_err(ConvertError::corrupt)?.into_owned(),
            is_dir: file.is_dir(),
            encrypted: file.encrypted(),
            size: file.size(),
        })
    }

    /// Decompresses entry `index` (duplicate names stay distinguishable this way) within the
    /// per-entry limit and the remaining budget; a failed read does not use up budget.
    pub fn read_index(&mut self, index: usize) -> Result<Vec<u8>> {
        let mut file = self.zip.by_index(index).map_err(ConvertError::corrupt)?;
        let name = file
            .name()
            .map(|n| n.into_owned())
            .unwrap_or_else(|_| format!("#{index}"));
        let too_big = |limit: u64, budget: u64| {
            ConvertError::Corrupt(if limit < budget {
                format!("archive entry {name} expands beyond the per-entry limit")
            } else {
                "archive expands beyond the 1 GB limit".into()
            })
        };
        let limit = self.budget.min(self.entry_limit);
        if file.size() > limit {
            return Err(too_big(limit, self.budget));
        }
        // The declared size may lie, so only a modest buffer is reserved for it.
        let mut buf = Vec::with_capacity(file.size().min(limit).min(MAX_RESERVED) as usize);
        (&mut file).take(limit + 1).read_to_end(&mut buf)?;
        if buf.len() as u64 > limit {
            return Err(too_big(limit, self.budget));
        }
        self.budget -= buf.len() as u64;
        Ok(buf)
    }
}

/// What the central directory says about one entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryInfo {
    pub name: String,
    pub is_dir: bool,
    pub encrypted: bool,
    /// Declared uncompressed size (not trusted).
    pub size: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn zip_with(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        let mut writer = zip::ZipWriter::new(&mut buf);
        for (name, data) in entries {
            writer
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
        buf.into_inner()
    }

    #[test]
    fn reads_entries_and_reports_missing_ones() {
        let bytes = zip_with(&[("word/document.xml", b"<w:document/>")]);
        let mut archive = Archive::open(&bytes).unwrap();
        assert!(archive.contains("word/document.xml"));
        assert_eq!(
            archive.read("word/document.xml").unwrap().unwrap(),
            b"<w:document/>"
        );
        assert_eq!(archive.read("missing.xml").unwrap(), None);
    }

    #[test]
    fn rejects_non_zip_input() {
        assert_eq!(
            Archive::open(b"not a zip").err().unwrap().kind(),
            crate::ErrorKind::Corrupt
        );
    }

    #[test]
    fn enforces_the_uncompressed_budget() {
        let bytes = zip_with(&[("a", &[b'x'; 64]), ("b", &[b'y'; 64])]);
        let mut archive = Archive::open(&bytes).unwrap().with_budget(100);
        assert!(archive.read("a").is_ok());
        assert_eq!(
            archive.read("b").unwrap_err().kind(),
            crate::ErrorKind::Corrupt
        );
    }

    #[test]
    fn enforces_the_per_entry_limit() {
        let bytes = zip_with(&[("small", &[b'x'; 16]), ("big", &[b'y'; 64])]);
        let mut archive = Archive::open(&bytes).unwrap().with_entry_limit(32);
        assert_eq!(archive.read("small").unwrap().unwrap().len(), 16);
        assert_eq!(
            archive.read("big").unwrap_err().kind(),
            crate::ErrorKind::Corrupt
        );
    }
}
