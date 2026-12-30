//! End-to-end qualification of `tequila install` and `tequila run --app`
//! (development plan Phase 18, "Application Installation Model"): the real
//! binary, run as a separate process, against a real MinGW-built fixture
//! standing in for an installer.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/pe")
        .join(name)
}

/// A fresh scratch directory for one test's `XDG_DATA_HOME`, so parallel
/// tests never share or collide over application directories.
fn scratch_xdg(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "tequila-cli-install-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn tequila(xdg: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tequila"))
        .env("XDG_DATA_HOME", xdg)
        .args(args)
        .output()
        .expect("spawn tequila")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn exit_code(output: &Output) -> i32 {
    output.status.code().unwrap_or_else(|| {
        panic!(
            "tequila was killed by a signal: {:?}\n{}",
            output.status,
            stderr(output)
        )
    })
}

fn app_dir(xdg: &Path, name: &str) -> PathBuf {
    xdg.join("tequila").join("apps").join(name)
}

#[test]
fn installing_creates_a_manifest_and_drive_c_skeleton_and_propagates_the_exit_code() {
    let xdg = scratch_xdg("basic");
    let installer = fixture("entry_exit.exe"); // ExitProcess(42) from deep frames
    let output = tequila(
        &xdg,
        &[
            "install",
            installer.to_str().unwrap(),
            "--name",
            "entry-exit-app",
            "--display",
            "headless",
        ],
    );
    assert_eq!(exit_code(&output), 42, "{}", stderr(&output));

    let dir = app_dir(&xdg, "entry-exit-app");
    let manifest = std::fs::read_to_string(dir.join("tequila-app.manifest")).unwrap();
    assert!(manifest.contains("name=entry-exit-app"), "{manifest}");
    assert!(
        manifest.contains(installer.to_str().unwrap())
            || manifest.contains(
                &std::fs::canonicalize(&installer)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            ),
        "{manifest}"
    );
    assert!(manifest.contains("created="), "{manifest}");

    let drive_c = dir.join("drive_c");
    for rel in [
        "Program Files",
        "Program Files (x86)",
        "Windows/System32",
        "Windows/SysWOW64",
        "ProgramData",
        "users/Public",
    ] {
        assert!(
            drive_c.join(rel).is_dir(),
            "missing {rel} under {}",
            drive_c.display()
        );
    }
}

#[test]
fn installing_without_a_name_derives_one_from_the_installer_filename() {
    let xdg = scratch_xdg("derived-name");
    let installer = fixture("entry_exit.exe");
    let output = tequila(
        &xdg,
        &["install", installer.to_str().unwrap(), "--display", "headless"],
    );
    assert_eq!(exit_code(&output), 42, "{}", stderr(&output));
    assert!(
        app_dir(&xdg, "entry_exit").join("tequila-app.manifest").is_file(),
        "{}",
        stderr(&output)
    );
}

#[test]
fn install_refuses_a_missing_installer() {
    let xdg = scratch_xdg("missing");
    let output = tequila(&xdg, &["install", "/does/not/exist/Setup.exe"]);
    assert_eq!(exit_code(&output), 127);
    assert!(stderr(&output).contains("cannot read"), "{}", stderr(&output));
}

#[test]
fn install_with_no_path_shows_usage() {
    let xdg = scratch_xdg("no-path");
    let output = tequila(&xdg, &["install"]);
    assert_eq!(exit_code(&output), 2);
    assert!(stderr(&output).contains("usage"), "{}", stderr(&output));
}

#[test]
fn run_app_flag_resolves_to_the_installed_app_directory() {
    let xdg = scratch_xdg("app-flag");
    let installer = fixture("entry_exit.exe");
    let install_output = tequila(
        &xdg,
        &[
            "install",
            installer.to_str().unwrap(),
            "--name",
            "reuse-app",
            "--display",
            "headless",
        ],
    );
    assert_eq!(exit_code(&install_output), 42, "{}", stderr(&install_output));

    // Place a second copy inside the app's own Program Files, standing in
    // for whatever the installer would have written there for real, then
    // launch it purely via `--app`, with no `--drive` at all.
    let dir = app_dir(&xdg, "reuse-app");
    let installed_exe = dir.join("drive_c/Program Files/entry_exit.exe");
    std::fs::copy(&installer, &installed_exe).unwrap();

    let run_output = tequila(
        &xdg,
        &[
            "run",
            "--app",
            "reuse-app",
            "--display",
            "headless",
            installed_exe.to_str().unwrap(),
        ],
    );
    assert_eq!(exit_code(&run_output), 42, "{}", stderr(&run_output));
}
