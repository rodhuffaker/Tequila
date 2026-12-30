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

/// A fresh scratch directory standing in for an already-installed
/// application's own directory, for `--adopt` tests: real files, but
/// never a real installer or executable unless the test asks for one.
fn scratch_source(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "tequila-cli-adopt-src-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("data")).unwrap();
    std::fs::write(dir.join("App.txt"), b"a stand-in installed application").unwrap();
    std::fs::write(dir.join("data/file.dat"), b"nested content").unwrap();
    dir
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

#[test]
fn adopt_copies_files_into_the_default_program_files_destination() {
    let xdg = scratch_xdg("adopt-basic");
    let source = scratch_source("basic");
    let output = tequila(
        &xdg,
        &["install", "--adopt", source.to_str().unwrap(), "--name", "adopted-app"],
    );
    assert_eq!(exit_code(&output), 0, "{}", stderr(&output));

    let dir = app_dir(&xdg, "adopted-app");
    let manifest = std::fs::read_to_string(dir.join("tequila-app.manifest")).unwrap();
    assert!(manifest.contains("name=adopted-app"), "{manifest}");
    assert!(manifest.contains(source.to_str().unwrap()), "{manifest}");

    let basename = source.file_name().unwrap().to_str().unwrap();
    let dest = dir.join("drive_c/Program Files").join(basename);
    assert_eq!(
        std::fs::read_to_string(dest.join("App.txt")).unwrap(),
        "a stand-in installed application"
    );
    assert_eq!(
        std::fs::read_to_string(dest.join("data/file.dat")).unwrap(),
        "nested content"
    );
}

#[test]
fn adopt_respects_a_custom_dest() {
    let xdg = scratch_xdg("adopt-dest");
    let source = scratch_source("dest");
    let output = tequila(
        &xdg,
        &[
            "install",
            "--adopt",
            source.to_str().unwrap(),
            "--name",
            "custom-dest-app",
            "--dest",
            "Program Files\\Custom App",
        ],
    );
    assert_eq!(exit_code(&output), 0, "{}", stderr(&output));

    let dest = app_dir(&xdg, "custom-dest-app").join("drive_c/Program Files/Custom App");
    assert!(dest.join("App.txt").is_file());
}

#[test]
fn adopt_refuses_a_dest_that_escapes_the_app_directory() {
    let xdg = scratch_xdg("adopt-traversal");
    let source = scratch_source("traversal");
    let output = tequila(
        &xdg,
        &[
            "install",
            "--adopt",
            source.to_str().unwrap(),
            "--name",
            "traversal-app",
            "--dest",
            "../../escaped",
        ],
    );
    assert_eq!(exit_code(&output), 2, "{}", stderr(&output));
    assert!(stderr(&output).contains("--dest"), "{}", stderr(&output));
    assert!(
        !xdg.join("escaped").exists(),
        "adopt must not have written outside the app directory"
    );
}

#[test]
fn adopt_refuses_a_missing_source_directory() {
    let xdg = scratch_xdg("adopt-missing");
    let output = tequila(&xdg, &["install", "--adopt", "/does/not/exist"]);
    assert_eq!(exit_code(&output), 127);
    assert!(stderr(&output).contains("--adopt"), "{}", stderr(&output));
}

#[test]
fn installer_and_adopt_together_is_refused() {
    let xdg = scratch_xdg("adopt-and-installer");
    let installer = fixture("entry_exit.exe");
    let source = scratch_source("conflict");
    let output = tequila(
        &xdg,
        &[
            "install",
            installer.to_str().unwrap(),
            "--adopt",
            source.to_str().unwrap(),
        ],
    );
    assert_eq!(exit_code(&output), 2);
    assert!(stderr(&output).contains("not both"), "{}", stderr(&output));
}

#[test]
fn adopted_executable_runs_via_run_app() {
    let xdg = scratch_xdg("adopt-run");
    let source = scratch_source("run");
    std::fs::copy(fixture("entry_exit.exe"), source.join("entry_exit.exe")).unwrap();

    let install_output = tequila(
        &xdg,
        &["install", "--adopt", source.to_str().unwrap(), "--name", "runnable-app"],
    );
    assert_eq!(exit_code(&install_output), 0, "{}", stderr(&install_output));

    let basename = source.file_name().unwrap().to_str().unwrap();
    let installed_exe = app_dir(&xdg, "runnable-app")
        .join("drive_c/Program Files")
        .join(basename)
        .join("entry_exit.exe");

    let run_output = tequila(
        &xdg,
        &[
            "run",
            "--app",
            "runnable-app",
            "--display",
            "headless",
            installed_exe.to_str().unwrap(),
        ],
    );
    assert_eq!(exit_code(&run_output), 42, "{}", stderr(&run_output));
}
