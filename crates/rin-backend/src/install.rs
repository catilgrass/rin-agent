//! Installation of the current Rin executable for the current user.

use std::fs;
use std::path::{Path, PathBuf};

use rin_core::install_marker_path;

use crate::storage::atomic::write_atomic;

#[cfg(target_os = "linux")]
const ICON_PNG: &[u8] = include_bytes!("../../../res/icon-pixel.png");

/// Installs the running executable and records its path in the install marker.
pub fn install() -> Result<PathBuf, String> {
    let source = std::env::current_exe()
        .map_err(|error| format!("Cannot determine the current executable: {error}"))?;
    let target = install_target();
    if !same_executable_path(&source, &target) {
        install_executable(&source, &target)?;
    }
    configure_desktop(&target)?;
    write_installed_marker(&target)?;
    remove_source(&source, &target);
    Ok(target)
}

fn write_installed_marker(executable: &Path) -> Result<(), String> {
    let marker =
        install_marker_path().ok_or_else(|| "Cannot determine the home directory".to_string())?;
    write_marker_at(&marker, executable)
}

fn write_marker_at(marker: &Path, executable: &Path) -> Result<(), String> {
    if let Some(parent) = marker.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            format!(
                "Cannot create install marker directory `{}`: {error}",
                parent.display()
            )
        })?;
    }
    let payload = format!("{}\n", executable.display());
    write_atomic(marker, payload.as_bytes()).map_err(|error| {
        format!(
            "Cannot write install marker `{}`: {error}",
            marker.display()
        )
    })
}

fn remove_source(source: &Path, target: &Path) {
    if same_executable_path(source, target) {
        return;
    }
    // Windows keeps a running executable open, so removal is best effort there.
    let _ = fs::remove_file(source);
}

#[cfg(windows)]
fn install_target() -> PathBuf {
    let root = std::env::var_os("ProgramFiles")
        .map_or_else(|| PathBuf::from(r"C:\Program Files"), PathBuf::from);
    root.join("rin").join("bin").join("rin.exe")
}

#[cfg(target_os = "linux")]
fn install_target() -> PathBuf {
    PathBuf::from("/usr/bin/rin")
}

#[cfg(windows)]
fn install_executable(source: &Path, target: &Path) -> Result<(), String> {
    let source_lit = ps_literal(&source.to_string_lossy());
    let target_lit = ps_literal(&target.to_string_lossy());
    let target_dir = target
        .parent()
        .map_or_else(String::new, |path| path.to_string_lossy().into_owned());
    let target_dir_lit = ps_literal(&target_dir);
    let script = format!(
        r#"param([switch]$Elevated)
$ErrorActionPreference = 'Stop'
if (-not $Elevated) {{
    $argLine = '-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "' + $PSCommandPath + '" -Elevated'
    $process = Start-Process -FilePath 'powershell.exe' -Verb RunAs -ArgumentList $argLine -Wait -PassThru
    exit $process.ExitCode
}}
New-Item -ItemType Directory -Force -Path {target_dir_lit} | Out-Null
Copy-Item -LiteralPath {source_lit} -Destination {target_lit} -Force
Remove-Item -LiteralPath {source_lit} -Force -ErrorAction SilentlyContinue
"#
    );
    run_powershell(&script)
}

#[cfg(windows)]
fn ps_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

#[cfg(windows)]
fn run_powershell(script: &str) -> Result<(), String> {
    use std::io::Write as _;
    use std::process::Command;

    let dir = std::env::temp_dir();
    let mut temp = None;
    for index in 0..1000 {
        let path = dir.join(format!("rin-install-{}-{index}.ps1", std::process::id()));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                file.write_all(script.as_bytes())
                    .map_err(|error| format!("Cannot write installation script: {error}"))?;
                temp = Some(path);
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(format!("Cannot create installation script: {error}"));
            }
        }
    }
    let path = temp.ok_or_else(|| "Cannot create a unique installation script".to_string())?;
    let output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-File",
        ])
        .arg(&path)
        .output();
    let _ = fs::remove_file(&path);
    let output = output.map_err(|error| format!("Cannot start PowerShell: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = stderr.trim();
    if detail.is_empty() {
        Err(format!("Installation failed with {}", output.status))
    } else {
        Err(format!("Installation failed: {detail}"))
    }
}

#[cfg(windows)]
fn configure_desktop(target: &Path) -> Result<(), String> {
    let target_text = ps_literal(&target.to_string_lossy());
    let target_dir = target
        .parent()
        .map_or_else(String::new, |path| path.to_string_lossy().into_owned());
    let target_dir = ps_literal(&target_dir);
    let script = format!(
        r"$ErrorActionPreference = 'Stop'
$binDir = Split-Path -Parent {target_text}
$current = [Environment]::GetEnvironmentVariable('Path', 'User')
if ($null -eq $current) {{ $current = '' }}
$parts = @($current -split ';' | Where-Object {{ $_ -ne '' }})
if ($parts -notcontains $binDir) {{
    $updated = (($parts + $binDir) -join ';')
    [Environment]::SetEnvironmentVariable('Path', $updated, 'User')
}}
$startMenu = Join-Path ([Environment]::GetFolderPath('ApplicationData')) 'Microsoft\Windows\Start Menu\Programs'
New-Item -ItemType Directory -Force -Path $startMenu | Out-Null
$shell = New-Object -ComObject WScript.Shell
$shortcut = $shell.CreateShortcut((Join-Path $startMenu 'Rin.lnk'))
$shortcut.TargetPath = {target_text}
$shortcut.WorkingDirectory = {target_dir}
$shortcut.IconLocation = {target_text}
$shortcut.Save()
"
    );
    run_powershell(&script)
}

#[cfg(target_os = "linux")]
fn install_executable(source: &Path, target: &Path) -> Result<(), String> {
    use std::process::Command;

    let args = |program: &str| {
        let mut command = Command::new(program);
        command
            .arg("install")
            .arg("-m")
            .arg("0755")
            .arg("--")
            .arg(source)
            .arg(target);
        command.output()
    };
    let output = match args("pkexec") {
        Ok(output) => output,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            args("sudo").map_err(|error| format!("Cannot start `sudo`: {error}"))?
        }
        Err(error) => return Err(format!("Cannot start `pkexec`: {error}")),
    };
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = stderr.trim();
    if detail.is_empty() {
        Err(format!(
            "Privileged installation failed with {}",
            output.status
        ))
    } else {
        Err(format!("Privileged installation failed: {detail}"))
    }
}

#[cfg(target_os = "linux")]
fn configure_desktop(target: &Path) -> Result<(), String> {
    use std::process::Command;

    let home =
        rin_core::home_dir().ok_or_else(|| "Cannot determine the home directory".to_string())?;
    let data = std::env::var_os("XDG_DATA_HOME")
        .filter(|value| !value.is_empty())
        .map_or_else(|| home.join(".local").join("share"), PathBuf::from);
    let icon_dir = data.join("icons/hicolor/32x32/apps");
    fs::create_dir_all(&icon_dir).map_err(|error| {
        format!(
            "Cannot create icon directory `{}`: {error}",
            icon_dir.display()
        )
    })?;
    let icon_path = icon_dir.join("rin.png");
    fs::write(&icon_path, ICON_PNG)
        .map_err(|error| format!("Cannot write icon `{}`: {error}", icon_path.display()))?;

    let applications = data.join("applications");
    fs::create_dir_all(&applications).map_err(|error| {
        format!(
            "Cannot create applications directory `{}`: {error}",
            applications.display()
        )
    })?;
    let desktop_path = applications.join("rin.desktop");
    let entry = desktop_entry(target);
    fs::write(&desktop_path, entry).map_err(|error| {
        format!(
            "Cannot write desktop entry `{}`: {error}",
            desktop_path.display()
        )
    })?;
    let _ = Command::new("gtk-update-icon-cache")
        .args(["-f", "-t"])
        .arg(data.join("icons/hicolor"))
        .status();
    Ok(())
}

#[cfg(any(target_os = "linux", test))]
fn desktop_entry(executable: &Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=Rin\nComment=Personal AI Agent\nExec={}\nIcon=rin\nTerminal=false\nCategories=Development;Utility;\n",
        executable.display()
    )
}

fn same_executable_path(first: &Path, second: &Path) -> bool {
    let first = fs::canonicalize(first).unwrap_or_else(|_| first.to_path_buf());
    let second = fs::canonicalize(second).unwrap_or_else(|_| second.to_path_buf());
    normalize_path(&first) == normalize_path(&second)
}

#[cfg(windows)]
fn normalize_path(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\").to_lowercase()
}

#[cfg(not(windows))]
fn normalize_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::{desktop_entry, write_marker_at};
    use std::fs;
    use std::path::Path;
    use tempfile::tempdir;

    #[test]
    fn writes_the_installed_executable_path_into_the_marker() {
        let home = tempdir().expect("temp home");
        let marker = home.path().join(".config/rin/installed");
        let executable = Path::new("/usr/bin/rin");
        write_marker_at(&marker, executable).expect("writes marker");
        assert_eq!(
            fs::read_to_string(&marker).expect("reads marker"),
            "/usr/bin/rin\n"
        );
    }

    #[test]
    fn desktop_entry_points_to_the_installed_binary_and_icon_name() {
        let entry = desktop_entry(Path::new("/usr/bin/rin"));
        assert!(entry.contains("Exec=/usr/bin/rin\n"));
        assert!(entry.contains("Icon=rin\n"));
    }
}
