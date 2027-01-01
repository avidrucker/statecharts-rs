//! Runs the vendored W3C SCXML IRP tests (mandatory, automated, ecmascript).
//!
//! A test passes by reaching `<final id="pass">`. As in fulcrologic/statecharts' IRP runner
//! (`src/test/com/fulcrologic/statecharts/irp/README.md`), each chart's states are first wrapped in
//! one compound state `_root`, so `pass` is not a top-level final: reaching it does not end the
//! session and empty its configuration (W3C SCXML Appendix D). Timers run on a manual clock, so
//! nothing waits. Every result is pinned: a test that starts failing breaks the
//! build, and so does one in `KNOWN_FAILURES` that starts passing.
#![cfg(feature = "scxml")]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use statecharts::{scxml, Machine, ManualClock, Session};

mod common;
use common::wrap_in_root;

/// Test id and the reason it fails.
const KNOWN_FAILURES: &[(&str, &str)] =
    &[("test224", "the guard is an inline JavaScript function, outside the expression subset")];

/// Runs the chart at `path`, wrapped, from `dir`: a copy of the cases directory, so that its
/// `<data src>` and `<invoke src>` files resolve as they do for the original.
fn run(path: &Path, dir: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let wrapped = dir.join(path.file_name().unwrap());
    std::fs::write(&wrapped, wrap_in_root(&text)?).map_err(|e| e.to_string())?;
    let chart = scxml::from_file(&wrapped).map_err(|e| e.to_string())?;
    let machine = Machine::new(chart).with_chart_loader(scxml::file_loader(dir));
    let mut s = Session::builder(Arc::new(machine))
        .clock(ManualClock::new())
        .start()
        .map_err(|e| e.to_string())?;
    s.run_until_idle().map_err(|e| e.to_string())?;
    let configuration = s.configuration();
    if configuration.iter().any(|id| id == "pass") {
        Ok(())
    } else {
        Err(format!("in {configuration:?}, running {}", s.is_running()))
    }
}

/// Rule: W3C SCXML conformance suite (IRP): each mandatory automated ECMAScript test MUST
///   reach <final id="pass">. README.md, Tests: all 159 except test224, whose guard is an
///   inline JavaScript function, outside the expression subset.
/// Given: the 159 vendored charts (not the sub-charts that they invoke), on a manual clock.
/// When: each runs until idle.
/// Then: 159 files are found; every chart except test224 ends in pass; test224 does not.
/// Kind: standard
/// Catches: any change that breaks a W3C test, and a fix that makes test224 pass while it is
///   still listed as failing.
#[test]
fn w3c_conformance() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/w3c/cases");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        // `testNNNsubM` files are charts that other tests invoke.
        .filter(|p| p.extension().is_some_and(|e| e == "scxml"))
        .filter(|p| !p.file_stem().unwrap().to_str().unwrap().contains("sub"))
        .collect();
    files.sort();
    assert_eq!(files.len(), 159, "test files are missing");

    // Each chart runs wrapped, from a copy of the cases directory (see `run`).
    let copy = std::env::temp_dir().join(format!("statecharts-w3c-{}", std::process::id()));
    std::fs::create_dir_all(&copy).unwrap();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let p = entry.unwrap().path();
        if p.is_file() {
            std::fs::copy(&p, copy.join(p.file_name().unwrap())).unwrap();
        }
    }

    let mut passed = 0;
    let mut surprises = Vec::new();
    for path in &files {
        let name = path.file_stem().unwrap().to_str().unwrap();
        let known = KNOWN_FAILURES.iter().find(|(n, _)| *n == name);
        match (run(path, &copy), known) {
            (Ok(()), None) => passed += 1,
            (Ok(()), Some(_)) => surprises.push(format!("{name}: listed as failing but passes")),
            (Err(e), None) => surprises.push(format!("{name}: {e}")),
            (Err(_), Some(_)) => {}
        }
    }
    println!("W3C SCXML: {passed}/{} pass", files.len());
    let _ = std::fs::remove_dir_all(&copy);
    assert!(surprises.is_empty(), "{passed} passed\n{}", surprises.join("\n"));
}
