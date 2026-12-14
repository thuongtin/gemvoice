//! The Visual C++ runtime import check: the parser on synthetic PE files built here, the
//! `gemvoice-pe-check` binary on a folder (negative: a PE importing VCRUNTIME140.dll is refused;
//! positive: a clean one passes), and on Windows this test executable itself, which is linked with
//! the same static C runtime (`.cargo/config.toml`) as the app.

use std::path::Path;
use std::process::Command;

use gemvoice_core::pe_imports::{self, Import, PeError, is_vc_runtime};
use proptest::prelude::*;

const SECTION_RVA: u32 = 0x1000;
const SECTION_RAW: usize = 0x200;
const IMAGE_BASE: u64 = 0x40_0000;

/// How a delay-load entry names its DLL: by RVA (current), or by virtual address (VC 6 layout).
#[derive(Clone, Copy)]
enum Delay {
    Rva,
    VirtualAddress,
}

/// A minimal PE32+ image: one section holding the import and delay-load tables and the names.
fn pe(imports: &[&str], delayed: &[&str], delay: Delay) -> Vec<u8> {
    let import_table = 0usize;
    let delay_table = import_table + 20 * (imports.len() + 1);
    let mut names = delay_table + 32 * (delayed.len() + 1);
    let mut section = vec![0u8; names];
    let rva = |offset: usize| SECTION_RVA + offset as u32;
    for (index, dll) in imports.iter().enumerate() {
        let at = import_table + 20 * index;
        section[at + 12..at + 16].copy_from_slice(&rva(names).to_le_bytes());
        section.extend_from_slice(dll.as_bytes());
        section.push(0);
        names = section.len();
    }
    for (index, dll) in delayed.iter().enumerate() {
        let at = delay_table + 32 * index;
        let (attributes, name) = match delay {
            Delay::Rva => (1u32, rva(names)),
            Delay::VirtualAddress => (0u32, (IMAGE_BASE + u64::from(rva(names))) as u32),
        };
        section[at..at + 4].copy_from_slice(&attributes.to_le_bytes());
        section[at + 4..at + 8].copy_from_slice(&name.to_le_bytes());
        section.extend_from_slice(dll.as_bytes());
        section.push(0);
        names = section.len();
    }
    section.resize(section.len().div_ceil(0x200) * 0x200, 0);

    let mut image = vec![0u8; SECTION_RAW];
    image[..2].copy_from_slice(b"MZ");
    image[0x3C..0x40].copy_from_slice(&0x40u32.to_le_bytes());
    image[0x40..0x44].copy_from_slice(b"PE\0\0");
    let coff = 0x44;
    image[coff..coff + 2].copy_from_slice(&0x8664u16.to_le_bytes());
    image[coff + 2..coff + 4].copy_from_slice(&1u16.to_le_bytes());
    image[coff + 16..coff + 18].copy_from_slice(&240u16.to_le_bytes());
    let optional = coff + 20;
    image[optional..optional + 2].copy_from_slice(&0x20Bu16.to_le_bytes());
    image[optional + 24..optional + 32].copy_from_slice(&IMAGE_BASE.to_le_bytes());
    image[optional + 108..optional + 112].copy_from_slice(&16u32.to_le_bytes());
    let directory = |image: &mut Vec<u8>, index: usize, at: usize, size: usize| {
        let entry = optional + 112 + 8 * index;
        image[entry..entry + 4].copy_from_slice(&rva(at).to_le_bytes());
        image[entry + 4..entry + 8].copy_from_slice(&(size as u32).to_le_bytes());
    };
    if !imports.is_empty() {
        directory(&mut image, 1, import_table, 20 * (imports.len() + 1));
    }
    if !delayed.is_empty() {
        directory(&mut image, 13, delay_table, 32 * (delayed.len() + 1));
    }
    let header = optional + 240;
    image[header..header + 6].copy_from_slice(b".idata");
    image[header + 8..header + 12].copy_from_slice(&(section.len() as u32).to_le_bytes());
    image[header + 12..header + 16].copy_from_slice(&SECTION_RVA.to_le_bytes());
    image[header + 16..header + 20].copy_from_slice(&(section.len() as u32).to_le_bytes());
    image[header + 20..header + 24].copy_from_slice(&(SECTION_RAW as u32).to_le_bytes());
    image.extend_from_slice(&section);
    image
}

fn dlls(found: &[Import]) -> Vec<(String, bool)> {
    found.iter().map(|import| (import.dll.clone(), import.delay)).collect()
}

#[test]
fn reads_imports_and_delay_loads() {
    let image = pe(&["KERNEL32.dll", "VCRUNTIME140.dll"], &["msvcp140.dll"], Delay::Rva);
    let found = pe_imports::imports(&image).unwrap();
    assert_eq!(
        dlls(&found),
        [("KERNEL32.dll".into(), false), ("VCRUNTIME140.dll".into(), false), ("msvcp140.dll".into(), true)]
    );
}

#[test]
fn reads_old_delay_load_entries_by_virtual_address() {
    let image = pe(&[], &["vcomp140.dll"], Delay::VirtualAddress);
    assert_eq!(dlls(&pe_imports::imports(&image).unwrap()), [("vcomp140.dll".into(), true)]);
}

#[test]
fn names_the_vc_runtime_and_nothing_windows_ships() {
    for dll in [
        "VCRUNTIME140.dll",
        "vcruntime140_1.dll",
        "MSVCP140.dll",
        "msvcp140_2.dll",
        "concrt140.dll",
        "VCOMP140.DLL",
        "vccorlib140.dll",
    ] {
        assert!(is_vc_runtime(dll), "{dll}");
    }
    for dll in [
        "KERNEL32.dll",
        "ucrtbase.dll",
        "api-ms-win-crt-runtime-l1-1-0.dll",
        "msvcrt.dll",
        "mfcore.dll",
        "MFPlat.DLL",
        "ntdll.dll",
    ] {
        assert!(!is_vc_runtime(dll), "{dll}");
    }
}

#[test]
fn refuses_what_is_not_a_pe_file() {
    assert_eq!(pe_imports::imports(b"hello"), Err(PeError::NotPe));
    assert_eq!(pe_imports::imports(b"MZ"), Err(PeError::NotPe));
    let mut image = pe(&["KERNEL32.dll"], &[], Delay::Rva);
    image[0x40] = b'X';
    assert_eq!(pe_imports::imports(&image), Err(PeError::NotPe));
}

#[test]
fn reports_a_truncated_pe_file_as_malformed() {
    let image = pe(&["KERNEL32.dll"], &[], Delay::Rva);
    assert!(matches!(pe_imports::imports(&image[..0x150]), Err(PeError::Malformed(_))));
    assert!(matches!(pe_imports::imports(&image[..SECTION_RAW + 8]), Err(PeError::Malformed(_))));
}

fn check(paths: &[&Path]) -> (Option<i32>, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_gemvoice-pe-check")).args(paths).output().unwrap();
    (output.status.code(), String::from_utf8_lossy(&output.stdout).into_owned())
}

#[test]
fn check_refuses_a_package_that_imports_vcruntime140() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("nsh")).unwrap();
    std::fs::write(dir.path().join("GemVoice.exe"), pe(&["KERNEL32.dll", "VCRUNTIME140.dll"], &[], Delay::Rva))
        .unwrap();
    std::fs::write(dir.path().join("nsh").join("app.json"), b"MZ but no PE header").unwrap();
    let (code, stdout) = check(&[dir.path()]);
    assert_eq!(code, Some(1), "{stdout}");
    assert!(stdout.contains("VC++ runtime: VCRUNTIME140.dll"), "{stdout}");
    assert!(stdout.contains("PE files: 1, failing: 1"), "{stdout}");
}

#[test]
fn check_refuses_a_delay_loaded_runtime_next_to_a_clean_exe() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("GemVoice.exe"), pe(&["KERNEL32.dll"], &[], Delay::Rva)).unwrap();
    std::fs::write(dir.path().join("helper.dll"), pe(&["KERNEL32.dll"], &["concrt140.dll"], Delay::Rva)).unwrap();
    let (code, stdout) = check(&[dir.path()]);
    assert_eq!(code, Some(1), "{stdout}");
    assert!(stdout.contains("concrt140.dll (delay-load)"), "{stdout}");
    assert!(stdout.contains("PE files: 2, failing: 1"), "{stdout}");
}

#[test]
fn check_passes_a_package_without_the_vc_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("GemVoice.exe");
    std::fs::write(
        &exe,
        pe(&["KERNEL32.dll", "USER32.dll", "api-ms-win-crt-heap-l1-1-0.dll"], &["bcrypt.dll"], Delay::Rva),
    )
    .unwrap();
    std::fs::write(dir.path().join("readme.txt"), b"not a binary").unwrap();
    let (code, stdout) = check(&[dir.path()]);
    assert_eq!(code, Some(0), "{stdout}");
    assert!(stdout.contains("VC++ runtime: none"), "{stdout}");
    assert!(stdout.contains("PE files: 1, failing: 0"), "{stdout}");
}

#[test]
fn check_fails_when_it_finds_no_pe_file() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("readme.txt"), b"not a binary").unwrap();
    assert_eq!(check(&[dir.path()]).0, Some(2));
}

/// The real static-CRT build: this test executable uses the same `.cargo/config.toml` as the app.
#[cfg(windows)]
#[test]
fn this_static_crt_build_imports_no_vc_runtime() {
    let exe = std::env::current_exe().unwrap();
    let found = pe_imports::imports(&std::fs::read(&exe).unwrap()).unwrap();
    assert!(found.iter().any(|import| import.dll.eq_ignore_ascii_case("KERNEL32.dll")), "{found:?}");
    let vc: Vec<&Import> = found.iter().filter(|import| is_vc_runtime(&import.dll)).collect();
    assert!(vc.is_empty(), "{vc:?}");
    let (code, stdout) = check(&[exe.as_path(), Path::new(env!("CARGO_BIN_EXE_gemvoice-pe-check"))]);
    assert_eq!(code, Some(0), "{stdout}");
}

proptest! {
    #[test]
    fn never_panics_on_damaged_files(cut in 0usize..2048, flips in proptest::collection::vec((0usize..2048, any::<u8>()), 0..16)) {
        let mut image = pe(&["KERNEL32.dll", "VCRUNTIME140.dll"], &["msvcp140.dll"], Delay::Rva);
        for (at, byte) in flips {
            let len = image.len();
            image[at % len] = byte;
        }
        image.truncate(cut.max(2));
        let _ = pe_imports::imports(&image);
    }
}
