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

/// Upstream repository holding provider brand icons.
const PROVIDER_REPO: &str = "https://github.com/lobehub/lobe-icons";
/// Pinned provider icon revision, so a fresh build gets the same files.
const PROVIDER_REV: &str = "c71762f85b4eb965f369de91a1063cd5cebbd623";
/// Files fetched from the provider icon repository and their local names.
const PROVIDER_FILES: &[(&str, &str)] = &[
    (
        "packages/static-svg/icons/deepseek-color.svg",
        "deepseek.svg",
    ),
    ("packages/static-svg/icons/openai.svg", "openai.svg"),
    ("packages/static-svg/icons/anthropic.svg", "anthropic.svg"),
    ("packages/static-svg/icons/stepfun-color.svg", "stepfun.svg"),
    ("packages/static-svg/icons/kimi-color.svg", "kimi.svg"),
    ("packages/static-svg/icons/zhipu-color.svg", "glm.svg"),
    ("packages/static-svg/icons/xiaomimimo.svg", "mimo.svg"),
    ("packages/static-svg/icons/minimax-color.svg", "minimax.svg"),
    ("packages/static-svg/icons/hunyuan-color.svg", "hunyuan.svg"),
    ("packages/static-svg/icons/gemini-color.svg", "gemini.svg"),
    ("LICENSE", "LICENSE"),
];
/// Destination of the provider icon files, relative to the workspace root.
const PROVIDER_DEST: &str = "THIRD_PARTY/provider-icons";
/// Scratch directory used while fetching provider icons.
const PROVIDER_PARTIAL: &str = "THIRD_PARTY/.provider-icons.partial";

fn main() {
    // Without this, Cargo reruns the script whenever any file in the crate changes, which would
    // cost a directory probe on every build.
    println!("cargo:rerun-if-changed=build.rs");
    // Watching the checkout's HEAD lets Cargo notice when THIRD_PARTY is deleted after a successful
    // build: the watched path goes missing, the script reruns, and fetches the icons again. A file
    // is watched instead of the directory because watching a directory would scan every icon.
    println!("cargo:rerun-if-changed=../../{DEST}/.git/HEAD");
    println!("cargo:rerun-if-changed=../../{PROVIDER_DEST}/.git/HEAD");

    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set by Cargo"));
    // The crate lives at crates/<crate>, so the workspace root is two ancestors up.
    let workspace = manifest_dir
        .ancestors()
        .nth(2)
        .expect("build script lives inside crates/<crate>")
        .to_path_buf();
    ensure_phosphor_icons(&workspace);
    ensure_provider_icons(&workspace);
}

fn ensure_phosphor_icons(workspace: &Path) {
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

    let partial = prepare_partial(workspace, PARTIAL);
    println!(
        "cargo:warning=fetching phosphor-icons into {} (first build only)",
        dest.display(),
    );
    fetch(&partial).unwrap_or_else(|err| panic!("failed to fetch phosphor-icons: {err}"));

    // Move after a complete checkout, so an interrupted build never leaves a half-filled DEST.
    fs::rename(&partial, &dest).expect("failed to move phosphor-icons into place");
    expose(&dest);
}

fn ensure_provider_icons(workspace: &Path) {
    let dest = workspace.join(PROVIDER_DEST);
    if provider_icons_ready(&dest) {
        expose_provider(&dest);
        return;
    }
    // The file list grows when a provider is added, so a checkout from an older
    // list is stale rather than broken; fetching the complete set again heals it.
    if dest.exists() {
        fs::remove_dir_all(&dest).expect("failed to remove incomplete provider-icons");
    }

    let partial = prepare_partial(workspace, PROVIDER_PARTIAL);
    println!(
        "cargo:warning=fetching provider-icons into {} (first build only)",
        dest.display(),
    );
    fetch_provider(&partial).unwrap_or_else(|err| panic!("failed to fetch provider-icons: {err}"));
    fs::rename(&partial, &dest).expect("failed to move provider-icons into place");
    expose_provider(&dest);
}

fn prepare_partial(workspace: &Path, partial: &str) -> PathBuf {
    let partial = workspace.join(partial);
    if partial.exists() {
        fs::remove_dir_all(&partial).expect("failed to remove stale partial checkout");
    }
    fs::create_dir_all(partial.parent().expect("partial path has a parent"))
        .expect("failed to create THIRD_PARTY");
    fs::create_dir_all(&partial).expect("failed to create partial checkout directory");
    partial
}

/// Tells the crate where the icons live, for `include_str!` / `include_bytes!`.
fn expose(dest: &Path) {
    println!("cargo:rustc-env=RIN_PHOSPHOR_ICONS_DIR={}", dest.display());
}

/// Tells the crate where the provider icons live, for `include_bytes!`.
fn expose_provider(dest: &Path) {
    println!("cargo:rustc-env=RIN_PROVIDER_ICONS_DIR={}", dest.display());
}

fn provider_icons_ready(dest: &Path) -> bool {
    PROVIDER_FILES
        .iter()
        .all(|(_, name)| dest.join(name).is_file())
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

/// Fetches the pinned provider icon files without downloading the whole icon set.
fn fetch_provider(dir: &Path) -> Result<(), String> {
    git(dir, &["init", "--quiet"])?;
    git(dir, &["remote", "add", "origin", PROVIDER_REPO])?;
    git(
        dir,
        &[
            "fetch",
            "--quiet",
            "--depth",
            "1",
            "--filter=blob:none",
            "origin",
            PROVIDER_REV,
        ],
    )?;
    for (source, name) in PROVIDER_FILES {
        let contents = git_output(dir, &["show", &format!("FETCH_HEAD:{source}")])?;
        fs::write(dir.join(name), contents)
            .map_err(|err| format!("failed to write {name}: {err}"))?;
    }
    Ok(())
}

/// Runs `git` in `dir` and turns a non-zero exit into an error carrying Git's stderr.
fn git(dir: &Path, args: &[&str]) -> Result<(), String> {
    git_output(dir, args).map(|_| ())
}

fn git_output(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|err| format!("failed to run `git {}`: {err}", args.join(" ")))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(format!(
            "`git {}` failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim(),
        ))
    }
}
