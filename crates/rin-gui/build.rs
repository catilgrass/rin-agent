//! Fetch the Phosphor icon assets used by the GUI into `THIRD_PARTY/phosphor-icons`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Upstream repository holding the Phosphor icon sources.
const REPO: &str = "https://github.com/phosphor-icons/core";

/// Pinned upstream revision, so a fresh build gets the same icons as everyone else.
const REV: &str = "2b75f3ad12b420c9504ef05df8d2564a28f8500e";

/// Sparse directories checked out from the upstream repository. Only the weights the GUI uses are
/// pulled: checking out the whole repository means about 18k files and takes minutes on Windows.
const SPARSE_PATHS: &[&str] = &["assets/regular", "assets/fill"];

/// Destination of the checkout, relative to the workspace root.
const DEST: &str = "THIRD_PARTY/phosphor-icons";

/// Scratch directory used while fetching, relative to the workspace root. It shares the volume
/// with [`DEST`] so the finished checkout can be moved into place with a rename.
const PARTIAL: &str = "THIRD_PARTY/.phosphor-icons.partial";

fn main() {
    // Without this, Cargo reruns the script whenever any file in the crate changes, which would
    // cost a directory probe on every build.
    println!("cargo:rerun-if-changed=build.rs");
    // Watching the checkout's HEAD lets Cargo notice when THIRD_PARTY is deleted after a successful
    // build: the watched path goes missing, the script reruns, and fetches the icons again. A file
    // is watched instead of the directory because watching a directory would scan every icon.
    println!("cargo:rerun-if-changed=../../{DEST}/.git/HEAD");

    let manifest_dir = PathBuf::from(
        env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set by Cargo"),
    );
    // The crate lives at crates/rin-gui, so the workspace root is two ancestors up.
    let workspace = manifest_dir
        .ancestors()
        .nth(2)
        .expect("build script lives inside crates/<crate>")
        .to_path_buf();
    let dest = workspace.join(DEST);

    if is_ready(&dest) {
        expose(&dest);
        return;
    }
    assert!(
        !dest.exists(),
        "{} exists but is incomplete; remove it and rebuild",
        dest.display(),
    );

    let partial = workspace.join(PARTIAL);
    if partial.exists() {
        fs::remove_dir_all(&partial).expect("failed to remove stale partial checkout");
    }
    fs::create_dir_all(partial.parent().expect("partial path has a parent"))
        .expect("failed to create THIRD_PARTY");
    fs::create_dir_all(&partial).expect("failed to create partial checkout directory");

    println!(
        "cargo:warning=fetching phosphor-icons into {} (first build only)",
        dest.display(),
    );
    fetch(&partial).unwrap_or_else(|err| panic!("failed to fetch phosphor-icons: {err}"));

    // Move after a complete checkout, so an interrupted build never leaves a half-filled DEST.
    fs::rename(&partial, &dest).expect("failed to move phosphor-icons into place");
    expose(&dest);
}

/// Tells the crate where the icons live, for `include_str!` / `include_bytes!`.
fn expose(dest: &Path) {
    println!("cargo:rustc-env=RIN_PHOSPHOR_ICONS_DIR={}", dest.display());
}

/// Checks that every sparse weight directory is present.
fn is_ready(dest: &Path) -> bool {
    SPARSE_PATHS.iter().all(|path| dest.join(path).is_dir())
}

/// Fetches the pinned revision with only [`SPARSE_PATHS`] checked out.
fn fetch(dir: &Path) -> Result<(), String> {
    git(dir, &["init", "--quiet"])?;
    git(dir, &["remote", "add", "origin", REPO])?;
    git(dir, &["sparse-checkout", "init", "--cone"])?;
    let mut sparse = vec!["sparse-checkout", "set"];
    sparse.extend_from_slice(SPARSE_PATHS);
    git(dir, &sparse)?;
    // Blobless fetch defers downloading files until checkout, which then asks only for the sparse
    // paths instead of all six weights.
    git(
        dir,
        &[
            "fetch",
            "--quiet",
            "--depth",
            "1",
            "--filter=blob:none",
            "origin",
            REV,
        ],
    )?;
    git(dir, &["checkout", "--quiet", "--detach", "FETCH_HEAD"])?;
    Ok(())
}

/// Runs `git` in `dir` and turns a non-zero exit into an error carrying Git's stderr.
fn git(dir: &Path, args: &[&str]) -> Result<(), String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|err| format!("failed to run `git {}`: {err}", args.join(" ")))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "`git {}` failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim(),
        ))
    }
}
