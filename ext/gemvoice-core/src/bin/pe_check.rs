//! `gemvoice-pe-check`: the release check that no PE file in the Windows package needs the Visual
//! C++ redistributable (a clean Windows does not have it, see `pe_imports`).
//!
//! ```text
//! gemvoice-pe-check <file-or-folder>...
//! ```
//! Lists every PE file found (folders recursively) with its imports. Exit 0: every PE file is
//! clean; 1: a PE file imports `vcruntime*`, `msvcp*`, `concrt*`, `vcomp*` or `vccorlib*`, or
//! cannot be read; 2: bad arguments, an I/O error, or no PE file found at all.

use std::path::PathBuf;
use std::process::ExitCode;

use gemvoice_core::pe_imports;

fn main() -> ExitCode {
    let paths: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    if paths.is_empty() {
        eprintln!("usage: gemvoice-pe-check <file-or-folder>...");
        return ExitCode::from(2);
    }
    let scanned = match pe_imports::scan(&paths) {
        Ok(scanned) => scanned,
        Err(error) => {
            eprintln!("gemvoice-pe-check: {error}");
            return ExitCode::from(2);
        }
    };
    let mut failed = 0;
    for file in &scanned {
        match &file.imports {
            Ok(all) => {
                let delay = all.iter().filter(|import| import.delay).count();
                let vc: Vec<String> = file
                    .vc_runtime()
                    .iter()
                    .map(
                        |import| if import.delay { format!("{} (delay-load)", import.dll) } else { import.dll.clone() },
                    )
                    .collect();
                let verdict = if vc.is_empty() { "none".to_owned() } else { vc.join(", ") };
                let names: Vec<&str> = all.iter().map(|import| import.dll.as_str()).collect();
                println!(
                    "{}: {} imports ({delay} delay-load); VC++ runtime: {verdict}",
                    file.path.display(),
                    all.len()
                );
                println!("  {}", names.join(", "));
            }
            Err(error) => println!("{}: {error}", file.path.display()),
        }
        if !file.passes() {
            failed += 1;
        }
    }
    println!("PE files: {}, failing: {failed}", scanned.len());
    if scanned.is_empty() {
        eprintln!("gemvoice-pe-check: no PE file found");
        return ExitCode::from(2);
    }
    if failed > 0 {
        eprintln!("gemvoice-pe-check: {failed} PE file(s) need the Visual C++ redistributable or cannot be read");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}
