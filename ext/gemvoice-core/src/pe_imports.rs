//! Import tables of Windows PE files (EXE and DLL), for the release check that no packaged binary
//! needs the Visual C++ redistributable: a clean Windows has the Universal CRT but no
//! `vcruntime140.dll`, and 0.2.5, which imported it, exited with 0xC0000135 there. Pure byte
//! parsing, so the check and its tests run on any host.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// One imported DLL: from the import table, or from the delay-load table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    pub dll: String,
    pub delay: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PeError {
    #[error("not a PE file")]
    NotPe,
    #[error("malformed PE: {0}")]
    Malformed(&'static str),
}

/// DLL name prefixes of the Visual C++ runtime that Windows does not ship (the redistributable).
const VC_RUNTIME_PREFIXES: [&str; 5] = ["vcruntime", "msvcp", "concrt", "vcomp", "vccorlib"];
const MAX_DESCRIPTORS: usize = 4096;
const MAX_NAME: usize = 260;

/// True for a DLL of the Visual C++ redistributable (`vcruntime*`, `msvcp*`, `concrt*`, `vcomp*`,
/// `vccorlib*`), compared without case.
pub fn is_vc_runtime(dll: &str) -> bool {
    let dll = dll.to_ascii_lowercase();
    VC_RUNTIME_PREFIXES.iter().any(|prefix| dll.starts_with(prefix))
}

struct Section {
    va: u32,
    virtual_size: u32,
    raw_ptr: u32,
    raw_size: u32,
}

struct Pe<'a> {
    bytes: &'a [u8],
    sections: Vec<Section>,
    image_base: u64,
}

fn read<const N: usize>(bytes: &[u8], at: usize) -> Result<[u8; N], PeError> {
    let end = at.checked_add(N).ok_or(PeError::Malformed("offset overflow"))?;
    let slice = bytes.get(at..end).ok_or(PeError::Malformed("truncated"))?;
    slice.try_into().map_err(|_| PeError::Malformed("truncated"))
}

fn u16_at(bytes: &[u8], at: usize) -> Result<u16, PeError> {
    read::<2>(bytes, at).map(u16::from_le_bytes)
}

fn u32_at(bytes: &[u8], at: usize) -> Result<u32, PeError> {
    read::<4>(bytes, at).map(u32::from_le_bytes)
}

fn u64_at(bytes: &[u8], at: usize) -> Result<u64, PeError> {
    read::<8>(bytes, at).map(u64::from_le_bytes)
}

impl<'a> Pe<'a> {
    fn parse(bytes: &'a [u8]) -> Result<(Self, [(u32, u32); 2]), PeError> {
        if bytes.get(..2) != Some(b"MZ") {
            return Err(PeError::NotPe);
        }
        let header = u32_at(bytes, 0x3C).map_err(|_| PeError::NotPe)? as usize;
        if bytes.get(header..header.saturating_add(4)) != Some(b"PE\0\0") {
            return Err(PeError::NotPe);
        }
        let coff = header + 4;
        let section_count = u16_at(bytes, coff + 2)? as usize;
        let optional_size = u16_at(bytes, coff + 16)? as usize;
        let optional = coff + 20;
        let (directories, image_base) = match u16_at(bytes, optional)? {
            0x10B => (optional + 96, u64::from(u32_at(bytes, optional + 28)?)),
            0x20B => (optional + 112, u64_at(bytes, optional + 24)?),
            _ => return Err(PeError::Malformed("unknown optional header magic")),
        };
        let directory_count = u32_at(bytes, directories - 4)? as usize;
        let directory = |index: usize| -> Result<(u32, u32), PeError> {
            let at = directories + 8 * index;
            if index >= directory_count || at + 8 > optional + optional_size {
                return Ok((0, 0));
            }
            Ok((u32_at(bytes, at)?, u32_at(bytes, at + 4)?))
        };
        let wanted = [directory(1)?, directory(13)?];
        let table = optional + optional_size;
        let sections = (0..section_count)
            .map(|index| {
                let at = table + 40 * index;
                Ok(Section {
                    virtual_size: u32_at(bytes, at + 8)?,
                    va: u32_at(bytes, at + 12)?,
                    raw_size: u32_at(bytes, at + 16)?,
                    raw_ptr: u32_at(bytes, at + 20)?,
                })
            })
            .collect::<Result<Vec<_>, PeError>>()?;
        Ok((Pe { bytes, sections, image_base }, wanted))
    }

    fn offset(&self, rva: u32) -> Result<usize, PeError> {
        self.sections
            .iter()
            .find_map(|section| {
                let delta = rva.checked_sub(section.va)?;
                let size = section.virtual_size.max(section.raw_size);
                (delta < size && delta < section.raw_size).then(|| section.raw_ptr as usize + delta as usize)
            })
            .ok_or(PeError::Malformed("address outside every section"))
    }

    fn name(&self, rva: u32) -> Result<String, PeError> {
        let start = self.offset(rva)?;
        let tail = self.bytes.get(start..).ok_or(PeError::Malformed("name outside the file"))?;
        let end =
            tail.iter().take(MAX_NAME).position(|&byte| byte == 0).ok_or(PeError::Malformed("unterminated name"))?;
        Ok(String::from_utf8_lossy(&tail[..end]).into_owned())
    }

    fn table(&self, rva: u32, stride: usize, delay: bool) -> Result<Vec<Import>, PeError> {
        let mut found = Vec::new();
        if rva == 0 {
            return Ok(found);
        }
        let start = self.offset(rva)?;
        for index in 0..MAX_DESCRIPTORS {
            let at = start + stride * index;
            let entry = self.bytes.get(at..at + stride).ok_or(PeError::Malformed("import table truncated"))?;
            if entry.iter().all(|&byte| byte == 0) {
                return Ok(found);
            }
            let name = if delay {
                let attributes = u32_at(entry, 0)?;
                let name = u32_at(entry, 4)?;
                // Version 1 tables hold RVAs; the old (VC 6) layout holds virtual addresses.
                if attributes & 1 == 1 {
                    name
                } else {
                    u32::try_from(u64::from(name).wrapping_sub(self.image_base))
                        .map_err(|_| PeError::Malformed("delay-load name address"))?
                }
            } else {
                u32_at(entry, 12)?
            };
            found.push(Import { dll: self.name(name)?, delay });
        }
        Err(PeError::Malformed("import table not terminated"))
    }
}

/// The DLLs a PE file imports, normal imports first, then delay-load ones.
pub fn imports(bytes: &[u8]) -> Result<Vec<Import>, PeError> {
    let (pe, [(import_rva, _), (delay_rva, _)]) = Pe::parse(bytes)?;
    let mut all = pe.table(import_rva, 20, false)?;
    all.extend(pe.table(delay_rva, 32, true)?);
    Ok(all)
}

/// The import list of one scanned PE file, or why it could not be read.
#[derive(Debug)]
pub struct Scanned {
    pub path: PathBuf,
    pub imports: Result<Vec<Import>, PeError>,
}

impl Scanned {
    /// The imported DLLs that belong to the Visual C++ redistributable.
    pub fn vc_runtime(&self) -> Vec<&Import> {
        self.imports
            .as_ref()
            .map(|all| all.iter().filter(|import| is_vc_runtime(&import.dll)).collect())
            .unwrap_or_default()
    }

    /// Clean: readable and free of Visual C++ runtime imports.
    pub fn passes(&self) -> bool {
        self.imports.is_ok() && self.vc_runtime().is_empty()
    }
}

fn starts_with_mz(path: &Path) -> io::Result<bool> {
    let mut magic = [0u8; 2];
    let mut file = fs::File::open(path)?;
    Ok(file.read(&mut magic)? == 2 && magic == *b"MZ")
}

fn collect(path: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    if path.is_dir() {
        let mut entries =
            fs::read_dir(path)?.map(|entry| entry.map(|entry| entry.path())).collect::<io::Result<Vec<_>>>()?;
        entries.sort();
        for entry in entries {
            collect(&entry, files)?;
        }
    } else if starts_with_mz(path)? {
        files.push(path.to_path_buf());
    }
    Ok(())
}

/// Every PE file under the given files and folders (recursively), with its imports. A file that
/// starts with `MZ` but has no PE header is not a PE file and is skipped.
pub fn scan(paths: &[PathBuf]) -> io::Result<Vec<Scanned>> {
    let mut files = Vec::new();
    for path in paths {
        collect(path, &mut files)?;
    }
    let mut scanned = Vec::new();
    for path in files {
        let imports = imports(&fs::read(&path)?);
        if imports != Err(PeError::NotPe) {
            scanned.push(Scanned { path, imports });
        }
    }
    Ok(scanned)
}
