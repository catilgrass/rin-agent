#![doc = include_str!("../README.md")]
#![deny(missing_docs)]
#![deny(warnings)]
#![deny(rust_2018_idioms)]
#![deny(clippy::pedantic)]
#![deny(clippy::nursery)]

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, ExitStatus};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

const PROFILE_DIR: &str = "debug";
const POLL_INTERVAL: Duration = Duration::from_millis(200);
const STABLE_INTERVAL: Duration = Duration::from_millis(100);
const STAGE_TIMEOUT: Duration = Duration::from_secs(10);
const QUIT_TIMEOUT: Duration = Duration::from_secs(5);
const QUIT_POLL_INTERVAL: Duration = Duration::from_millis(50);
const RELOAD_FILE: &str = "rin.reload";
const RELOAD_ENV: &str = "RIN_DEBUG_RELOAD_FILE";

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("rin-debugger: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> io::Result<ExitCode> {
    let current =
        env::current_exe().map_err(|error| describe(&error, "cannot locate rin-debugger"))?;
    let Some(layout) = Layout::from_exe(&current) else {
        return Err(io::Error::other(format!(
            "cannot derive the target directory from `{}`",
            current.display()
        )));
    };
    if current != layout.debugger {
        copy_replacing(&current, &layout.debugger)?;
        return launch_relocated(&layout);
    }
    manage_rin(&layout)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Layout {
    debugger: PathBuf,
    rin_source: PathBuf,
    rin_deployed: PathBuf,
    rin_staging: PathBuf,
}

impl Layout {
    fn from_exe(exe: &Path) -> Option<Self> {
        let parent = exe.parent()?;
        let target_root = if parent.file_name() == Some(OsStr::new(PROFILE_DIR)) {
            parent.parent()?.to_path_buf()
        } else {
            parent.to_path_buf()
        };
        Some(Self {
            debugger: target_root.join(format!("rin-debugger{}", env::consts::EXE_SUFFIX)),
            rin_source: target_root.join(PROFILE_DIR).join(rin_name()),
            rin_deployed: target_root.join(rin_name()),
            rin_staging: target_root.join(staging_name()),
        })
    }

    fn reload_file(&self) -> PathBuf {
        self.rin_deployed.with_file_name(RELOAD_FILE)
    }

    fn reload_ack_file(&self) -> PathBuf {
        self.rin_deployed
            .with_file_name(format!("{RELOAD_FILE}.ack"))
    }
}

fn rin_name() -> String {
    format!("rin{}", env::consts::EXE_SUFFIX)
}

fn staging_name() -> String {
    format!("rin.next{}", env::consts::EXE_SUFFIX)
}

#[cfg(unix)]
fn launch_relocated(layout: &Layout) -> io::Result<ExitCode> {
    use std::os::unix::process::CommandExt;

    let error = forwarded_command(&layout.debugger).exec();
    Err(describe(
        &error,
        format!("cannot start `{}`", layout.debugger.display()),
    ))
}

#[cfg(not(unix))]
fn launch_relocated(layout: &Layout) -> io::Result<ExitCode> {
    let status = forwarded_command(&layout.debugger)
        .status()
        .map_err(|error| {
            describe(
                &error,
                format!("cannot start `{}`", layout.debugger.display()),
            )
        })?;
    Ok(exit_code(status))
}

fn forwarded_command(path: &Path) -> Command {
    let mut command = Command::new(path);
    command.args(env::args_os().skip(1));
    command
}

fn spawn_child(layout: &Layout) -> io::Result<Child> {
    forwarded_command(&layout.rin_deployed)
        .env(RELOAD_ENV, layout.reload_file())
        .spawn()
        .map_err(|error| {
            describe(
                &error,
                format!("cannot start `{}`", layout.rin_deployed.display()),
            )
        })
}

fn clear_reload_files(layout: &Layout) {
    let _ = fs::remove_file(layout.reload_file());
    let _ = fs::remove_file(layout.reload_ack_file());
}

fn manage_rin(layout: &Layout) -> io::Result<ExitCode> {
    if file_state(&layout.rin_source).is_none() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "`{}` does not exist, build rin with `cargo build -p rin` first",
                layout.rin_source.display()
            ),
        ));
    }
    let mut known_state = stage_replacement(&layout.rin_source, &layout.rin_staging)?;
    replace_deployed(&layout.rin_staging, &layout.rin_deployed)?;
    clear_reload_files(layout);
    let mut child = spawn_child(layout)?;
    eprintln!("rin-debugger: watching `{}`", layout.rin_source.display());
    eprintln!(
        "rin-debugger: graceful reload trigger `{}`",
        layout.reload_file().display()
    );
    loop {
        if let Some(status) = child.try_wait()? {
            if layout.reload_ack_file().exists() {
                clear_reload_files(layout);
                if let Some(state) = file_state(&layout.rin_source)
                    && state != known_state
                {
                    match stage_replacement(&layout.rin_source, &layout.rin_staging) {
                        Ok(new_state) => {
                            replace_deployed(&layout.rin_staging, &layout.rin_deployed)?;
                            known_state = new_state;
                        }
                        Err(error) => {
                            eprintln!("rin-debugger: cannot stage the new rin binary: {error}");
                        }
                    }
                }
                child = spawn_child(layout)?;
                eprintln!("rin-debugger: restarted rin");
                continue;
            }
            return Ok(exit_code(status));
        }
        if let Some(state) = file_state(&layout.rin_source)
            && state != known_state
        {
            match stage_replacement(&layout.rin_source, &layout.rin_staging) {
                Ok(new_state) => {
                    restart(&mut child, layout)?;
                    known_state = new_state;
                    eprintln!("rin-debugger: restarted rin");
                }
                Err(error) => {
                    eprintln!("rin-debugger: cannot stage the new rin binary: {error}");
                }
            }
        }
        thread::sleep(POLL_INTERVAL);
    }
}

fn restart(child: &mut Child, layout: &Layout) -> io::Result<()> {
    request_graceful_quit(child, layout)?;
    clear_reload_files(layout);
    replace_deployed(&layout.rin_staging, &layout.rin_deployed)?;
    *child = spawn_child(layout)?;
    Ok(())
}

fn request_graceful_quit(child: &mut Child, layout: &Layout) -> io::Result<()> {
    if child.try_wait()?.is_some() {
        return Ok(());
    }
    fs::write(layout.reload_file(), b"reload").map_err(|error| {
        describe(
            &error,
            format!("cannot write `{}`", layout.reload_file().display()),
        )
    })?;
    let deadline = Instant::now() + QUIT_TIMEOUT;
    while Instant::now() < deadline {
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        thread::sleep(QUIT_POLL_INTERVAL);
    }
    stop_child(child)
}

fn stop_child(child: &mut Child) -> io::Result<()> {
    if child.try_wait()?.is_some() {
        return Ok(());
    }
    if let Err(error) = child.kill() {
        if child.try_wait()?.is_none() {
            return Err(describe(&error, "cannot stop rin"));
        }
        return Ok(());
    }
    child.wait()?;
    Ok(())
}

fn copy_replacing(source: &Path, destination: &Path) -> io::Result<()> {
    match fs::remove_file(destination) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(describe(
                &error,
                format!("cannot remove `{}`", destination.display()),
            ));
        }
    }
    fs::copy(source, destination).map_err(|error| {
        describe(
            &error,
            format!(
                "cannot copy `{}` to `{}`",
                source.display(),
                destination.display()
            ),
        )
    })?;
    Ok(())
}

fn replace_deployed(staging: &Path, deployed: &Path) -> io::Result<()> {
    match fs::remove_file(deployed) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(describe(
                &error,
                format!("cannot remove `{}`", deployed.display()),
            ));
        }
    }
    fs::rename(staging, deployed).map_err(|error| {
        describe(
            &error,
            format!(
                "cannot move `{}` to `{}`",
                staging.display(),
                deployed.display()
            ),
        )
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileState {
    len: u64,
    modified: SystemTime,
}

fn file_state(path: &Path) -> Option<FileState> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) => {
            if error.kind() != io::ErrorKind::NotFound {
                eprintln!("rin-debugger: cannot inspect `{}`: {error}", path.display());
            }
            return None;
        }
    };
    let modified = match metadata.modified() {
        Ok(modified) => modified,
        Err(error) => {
            eprintln!(
                "rin-debugger: cannot read the modification time of `{}`: {error}",
                path.display()
            );
            return None;
        }
    };
    Some(FileState {
        len: metadata.len(),
        modified,
    })
}

fn stage_replacement(source: &Path, staging: &Path) -> io::Result<FileState> {
    let deadline = Instant::now() + STAGE_TIMEOUT;
    let mut previous = None;
    loop {
        if let Some(state) = file_state(source) {
            if previous == Some(state) {
                match fs::copy(source, staging) {
                    Ok(_) => {
                        let source_unchanged = file_state(source) == Some(state);
                        let copied_length =
                            file_state(staging).is_some_and(|copied| copied.len == state.len);
                        if source_unchanged && copied_length {
                            return Ok(state);
                        }
                        previous = file_state(source);
                    }
                    Err(error) => {
                        if Instant::now() >= deadline {
                            return Err(describe(
                                &error,
                                format!(
                                    "cannot copy `{}` to `{}`",
                                    source.display(),
                                    staging.display()
                                ),
                            ));
                        }
                    }
                }
            } else {
                previous = Some(state);
            }
        } else {
            previous = None;
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("`{}` did not become readable in time", source.display()),
            ));
        }
        thread::sleep(STABLE_INTERVAL);
    }
}

fn exit_code(status: ExitStatus) -> ExitCode {
    status
        .code()
        .and_then(|code| u8::try_from(code).ok())
        .map_or(ExitCode::FAILURE, ExitCode::from)
}

fn describe(error: &io::Error, context: impl Into<String>) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", context.into()))
}

#[cfg(test)]
mod tests {
    use super::{Layout, replace_deployed, stage_replacement};
    use std::env;
    use std::fs;
    use std::path::Path;
    use tempfile::tempdir;

    fn bin(name: &str) -> String {
        format!("{name}{}", env::consts::EXE_SUFFIX)
    }

    #[test]
    fn layout_relocates_from_the_profile_directory() {
        let exe = Path::new("workspace")
            .join("target")
            .join("debug")
            .join(bin("rin-debugger"));
        let layout = Layout::from_exe(&exe).expect("layout");
        let target_root = Path::new("workspace").join("target");
        assert_eq!(layout.debugger, target_root.join(bin("rin-debugger")));
        assert_eq!(
            layout.rin_source,
            target_root.join("debug").join(bin("rin"))
        );
        assert_eq!(layout.rin_deployed, target_root.join(bin("rin")));
        assert_eq!(layout.rin_staging, target_root.join(bin("rin.next")));
        assert_eq!(layout.reload_file(), target_root.join("rin.reload"));
        assert_eq!(layout.reload_ack_file(), target_root.join("rin.reload.ack"));
    }

    #[test]
    fn layout_keeps_the_target_root_location_when_already_relocated() {
        let target_root = Path::new("workspace").join("target");
        let exe = target_root.join(bin("rin-debugger"));
        let layout = Layout::from_exe(&exe).expect("layout");
        assert_eq!(layout.debugger, exe);
        assert_eq!(
            layout.rin_source,
            target_root.join("debug").join(bin("rin"))
        );
    }

    #[test]
    fn stages_a_stable_binary_and_replaces_the_deployed_one() {
        let dir = tempdir().expect("temp dir");
        let source_dir = dir.path().join("debug");
        fs::create_dir_all(&source_dir).expect("source dir");
        let source = source_dir.join(bin("rin"));
        let staging = dir.path().join(bin("rin.next"));
        let deployed = dir.path().join(bin("rin"));
        fs::write(&source, b"new binary").expect("writes source");
        fs::write(&deployed, b"old binary").expect("writes deployed");

        let state = stage_replacement(&source, &staging).expect("stages");
        assert_eq!(
            state.len,
            u64::try_from(b"new binary".len()).expect("length")
        );
        assert_eq!(fs::read(&staging).expect("reads staging"), b"new binary");

        replace_deployed(&staging, &deployed).expect("replaces");
        assert_eq!(fs::read(&deployed).expect("reads deployed"), b"new binary");
        assert!(!staging.exists());
    }
}
