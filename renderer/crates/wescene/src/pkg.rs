//! Scene packages (`scene.pkg`): a header listing files, then their bytes.
//!
//! ```text
//! u32 len, "PKGV0019"          version
//! u32 count
//! count × { u32 len, name, u32 offset, u32 length }
//! file bytes; offsets count from the end of the header
//! ```

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::error::{Result, format_error};
use crate::reader::Reader;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    /// From the start of the data, after the header.
    pub offset: u64,
    pub len: u64,
}

/// An open package. Files are read on demand; packages can be hundreds of MB.
#[derive(Debug)]
pub struct Package {
    pub path: PathBuf,
    pub version: String,
    entries: Vec<Entry>,
    data_start: u64,
    file: Mutex<File>,
}

/// The header can't be bigger than this; real ones are a few KB.
const MAX_HEADER: u64 = 16 << 20;

impl Package {
    pub fn open(path: impl AsRef<Path>) -> Result<Package> {
        let path = path.as_ref().to_path_buf();
        let mut file = File::open(&path)?;
        let size = file.metadata()?.len();
        let mut head = vec![0; size.min(MAX_HEADER) as usize];
        file.read_exact(&mut head)?;
        let (version, entries, data_start) = parse_header(&head)?;
        for e in &entries {
            if data_start + e.offset + e.len > size {
                return format_error(format!("{}: {} runs past the end of the package", path.display(), e.name));
            }
        }
        Ok(Package { path, version, entries, data_start, file: Mutex::new(file) })
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn entry(&self, name: &str) -> Option<&Entry> {
        let name = normalize(name);
        self.entries.iter().find(|e| normalize(&e.name) == name)
    }

    /// A file's bytes, or None if the package doesn't have it.
    pub fn read(&self, name: &str) -> Result<Option<Vec<u8>>> {
        let Some(entry) = self.entry(name) else { return Ok(None) };
        let mut bytes = vec![0; entry.len as usize];
        let mut file = self.file.lock().unwrap();
        file.seek(SeekFrom::Start(self.data_start + entry.offset))?;
        file.read_exact(&mut bytes)?;
        Ok(Some(bytes))
    }
}

/// Paths inside packages use `/`; scenes sometimes write `\` or a leading `/`.
pub fn normalize(name: &str) -> String {
    name.replace('\\', "/").trim_start_matches('/').to_ascii_lowercase()
}

fn parse_header(bytes: &[u8]) -> Result<(String, Vec<Entry>, u64)> {
    let mut r = Reader::new(bytes);
    let version = r.sized_string("package version")?;
    if !version.starts_with("PKGV") {
        return format_error(format!("not a scene package (starts {version:?})"));
    }
    // Each entry takes at least 12 bytes.
    let count = r.count(12, "file count")?;
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let name = r.sized_string("file name")?;
        let offset = r.u32("file offset")? as u64;
        let len = r.u32("file length")? as u64;
        entries.push(Entry { name, offset, len });
    }
    Ok((version, entries, r.pos() as u64))
}

/// Builds a package in memory, for tests.
pub fn build(version: &str, files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend((version.len() as u32).to_le_bytes());
    out.extend(version.as_bytes());
    out.extend((files.len() as u32).to_le_bytes());
    let mut offset = 0u32;
    for (name, data) in files {
        out.extend((name.len() as u32).to_le_bytes());
        out.extend(name.as_bytes());
        out.extend(offset.to_le_bytes());
        out.extend((data.len() as u32).to_le_bytes());
        offset += data.len() as u32;
    }
    for (_, data) in files {
        out.extend(*data);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_temp(name: &str, bytes: &[u8]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wescene-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("scene.pkg");
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn lists_and_reads_files() {
        let path = write_temp("lists", &build("PKGV0019", &[("scene.json", b"{}"), ("materials/a.json", b"[1,2]")]));
        let pkg = Package::open(&path).unwrap();
        assert_eq!(pkg.version, "PKGV0019");
        assert_eq!(pkg.entries().len(), 2);
        assert_eq!(pkg.read("materials/a.json").unwrap().unwrap(), b"[1,2]");
        assert_eq!(pkg.read("\\Materials\\A.json").unwrap().unwrap(), b"[1,2]", "slashes and case");
        assert_eq!(pkg.read("nope.json").unwrap(), None);
    }

    #[test]
    fn refuses_what_isnt_a_package_or_is_cut_short() {
        let path = write_temp("bad", b"\x04\0\0\0JUNK\0\0\0\0");
        assert!(Package::open(&path).unwrap_err().to_string().contains("not a scene package"));

        let mut bytes = build("PKGV0001", &[("a", b"12345")]);
        bytes.truncate(bytes.len() - 2);
        let path = write_temp("short", &bytes);
        assert!(Package::open(&path).unwrap_err().to_string().contains("past the end"));

        // A count far bigger than the file.
        let path = write_temp("count", b"\x08\0\0\0PKGV0001\xff\xff\xff\x00");
        assert!(Package::open(&path).is_err());
    }
}
