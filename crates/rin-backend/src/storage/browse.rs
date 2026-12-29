//! Directory listings and shortcut resolution for the frontend directory picker.

use std::fs;
use std::path::{Path, PathBuf};

use rin_core::{DirectoryEntry, DirectoryEntryKind, DirectoryView};

/// Shell Link header size from the Windows shortcut format.
#[cfg(any(windows, test))]
const LNK_HEADER_SIZE: usize = 0x4c;
/// Shell Link class identifier that starts every valid shortcut file.
#[cfg(any(windows, test))]
const LNK_CLSID: [u8; 16] = [
    0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];
/// Link flag telling that a `LinkTargetIDList` follows the header.
#[cfg(any(windows, test))]
const LNK_HAS_LINK_TARGET_ID_LIST: u32 = 0x0001;
/// Link flag telling that a `LinkInfo` structure follows.
#[cfg(any(windows, test))]
const LNK_HAS_LINK_INFO: u32 = 0x0002;
/// Link flag telling that a display name string follows the `LinkInfo`.
#[cfg(any(windows, test))]
const LNK_HAS_NAME: u32 = 0x0004;
/// Link flag telling that a relative path string follows the display name.
#[cfg(any(windows, test))]
const LNK_HAS_RELATIVE_PATH: u32 = 0x0008;
/// Link flag telling that a working directory string follows the relative path.
#[cfg(any(windows, test))]
const LNK_HAS_WORKING_DIR: u32 = 0x0010;
/// Link flag telling that arguments follow the working directory.
#[cfg(any(windows, test))]
const LNK_HAS_ARGUMENTS: u32 = 0x0020;
/// Link flag telling that an icon location follows the arguments.
#[cfg(any(windows, test))]
const LNK_HAS_ICON_LOCATION: u32 = 0x0040;
/// Link flag telling that string data is UTF-16LE instead of ANSI.
#[cfg(any(windows, test))]
const LNK_IS_UNICODE: u32 = 0x0080;
/// Link info flag telling that a local base path is present.
#[cfg(any(windows, test))]
const LINK_INFO_LOCAL_BASE_PATH: u32 = 0x0000_0001;
/// Extra data signature of an `EnvironmentVariableDataBlock`.
#[cfg(any(windows, test))]
const LNK_ENVIRONMENT_BLOCK: u32 = 0xa000_0001;
/// Fixed size of an `EnvironmentVariableDataBlock`.
#[cfg(any(windows, test))]
const LNK_ENVIRONMENT_BLOCK_SIZE: usize = 0x314;

/// Reads one directory on the backend filesystem for the directory picker.
///
/// An absent `path` starts at `home`. Errors carry the failed path and the
/// operating system message so the picker can state why entering or going back
/// is refused.
///
/// # Errors
///
/// Returns a message when no home directory is known, the path is not absolute,
/// the path is missing or not a directory, or the directory cannot be read.
pub fn browse(home: Option<&Path>, path: Option<&Path>) -> Result<DirectoryView, String> {
    let requested = match path {
        Some(path) => path.to_path_buf(),
        None => home
            .map(Path::to_path_buf)
            .ok_or_else(|| "Cannot determine the home directory.".to_string())?,
    };
    if !requested.is_absolute() {
        return Err(format!(
            "`{}` is not an absolute directory path.",
            requested.display()
        ));
    }
    let metadata = fs::metadata(&requested)
        .map_err(|error| format!("Cannot open `{}`: {error}", requested.display()))?;
    if !metadata.is_dir() {
        return Err(format!("`{}` is not a directory.", requested.display()));
    }
    let listing = fs::read_dir(&requested)
        .map_err(|error| format!("Cannot read `{}`: {error}", requested.display()))?;
    let mut entries = Vec::new();
    for item in listing {
        let item =
            item.map_err(|error| format!("Cannot read `{}`: {error}", requested.display()))?;
        let Ok(file_type) = item.file_type() else {
            continue;
        };
        let path = item.path();
        let (kind, is_link, target) = classify(&path, file_type);
        entries.push(DirectoryEntry {
            name: item.file_name().to_string_lossy().into_owned(),
            path: target.unwrap_or(path),
            kind,
            is_link,
        });
    }
    entries.sort_by_cached_key(|entry| {
        (
            entry_rank(entry.kind),
            entry.name.to_lowercase(),
            entry.name.clone(),
        )
    });
    let parent = requested.parent().map(Path::to_path_buf);
    Ok(DirectoryView {
        path: requested,
        parent,
        entries,
    })
}

/// Orders directories before files in a listing.
const fn entry_rank(kind: DirectoryEntryKind) -> u8 {
    match kind {
        DirectoryEntryKind::Dir => 0,
        DirectoryEntryKind::File => 1,
    }
}

/// Classifies one directory entry, following links for their target kind.
///
/// The third value is the directory to open for a shortcut whose target is a
/// directory, so entering the row lands on the target rather than the file.
fn classify(path: &Path, file_type: fs::FileType) -> (DirectoryEntryKind, bool, Option<PathBuf>) {
    #[cfg(windows)]
    if file_type.is_file()
        && path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("lnk"))
    {
        if let Some(target) = resolve_lnk(path)
            && target.is_dir()
        {
            return (DirectoryEntryKind::Dir, true, Some(target));
        }
        return (DirectoryEntryKind::File, true, None);
    }
    if is_symlink(file_type) {
        let kind = match fs::metadata(path) {
            Ok(metadata) if metadata.is_dir() => DirectoryEntryKind::Dir,
            _ => DirectoryEntryKind::File,
        };
        return (kind, true, None);
    }
    let kind = if file_type.is_dir() {
        DirectoryEntryKind::Dir
    } else {
        DirectoryEntryKind::File
    };
    (kind, false, None)
}

/// Returns whether a file type is a symbolic link or a Windows reparse point.
fn is_symlink(file_type: fs::FileType) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt as _;
        if file_type.is_symlink_dir() || file_type.is_symlink_file() {
            return true;
        }
    }
    file_type.is_symlink()
}

/// Resolves a Windows shortcut to the first existing target path it records.
#[cfg(windows)]
fn resolve_lnk(path: &Path) -> Option<PathBuf> {
    let data = fs::read(path).ok()?;
    let parsed = parse_lnk(&data)?;
    let parent = path.parent();
    let relative = parsed
        .relative
        .and_then(|relative| parent.map(|parent| parent.join(relative)));
    [parsed.local_base, parsed.environment_target, relative]
        .into_iter()
        .flatten()
        .find(|candidate| candidate.exists())
}

/// Target paths stored in a parsed shortcut, in lookup priority order.
#[cfg(any(windows, test))]
struct LnkTarget {
    local_base: Option<PathBuf>,
    environment_target: Option<PathBuf>,
    relative: Option<PathBuf>,
}

/// Extracts candidate target paths from a Shell Link binary image.
#[cfg(any(windows, test))]
fn parse_lnk(data: &[u8]) -> Option<LnkTarget> {
    if data.len() < LNK_HEADER_SIZE {
        return None;
    }
    if read_u32(data, 0)? as usize != LNK_HEADER_SIZE || data.get(4..20)? != LNK_CLSID {
        return None;
    }
    let flags = read_u32(data, 20)?;
    let mut cursor = LNK_HEADER_SIZE;
    if flags & LNK_HAS_LINK_TARGET_ID_LIST != 0 {
        let size = usize::from(read_u16(data, cursor)?);
        cursor = cursor.checked_add(2)?.checked_add(size)?;
        if cursor > data.len() {
            return None;
        }
    }
    let mut local_base = None;
    if flags & LNK_HAS_LINK_INFO != 0 {
        let (target, next) = parse_link_info(data, cursor)?;
        local_base = target;
        cursor = next;
    }
    let unicode = flags & LNK_IS_UNICODE != 0;
    let mut relative = None;
    let string_flags = [
        LNK_HAS_NAME,
        LNK_HAS_RELATIVE_PATH,
        LNK_HAS_WORKING_DIR,
        LNK_HAS_ARGUMENTS,
        LNK_HAS_ICON_LOCATION,
    ];
    for (slot, bit) in string_flags.into_iter().enumerate() {
        if flags & bit == 0 {
            continue;
        }
        let count = usize::from(read_u16(data, cursor)?);
        let byte_count = if unicode {
            count.checked_mul(2)?
        } else {
            count
        };
        let start = cursor.checked_add(2)?;
        let end = start.checked_add(byte_count)?;
        if end > data.len() {
            return None;
        }
        if slot == 1 {
            relative = decode_counted(data.get(start..end)?, unicode)
                .filter(|text| !text.is_empty())
                .map(PathBuf::from);
        }
        cursor = end;
    }
    let environment_target = find_environment_target(data, cursor);
    Some(LnkTarget {
        local_base,
        environment_target,
        relative,
    })
}

/// Parses a `LinkInfo` structure and returns its local target and the offset after it.
#[cfg(any(windows, test))]
fn parse_link_info(data: &[u8], start: usize) -> Option<(Option<PathBuf>, usize)> {
    let size = read_u32(data, start)?;
    let size = usize::try_from(size).ok()?;
    let end = start.checked_add(size)?;
    if size < 0x1c || end > data.len() {
        return None;
    }
    let header_size = read_u32(data, start.checked_add(4)?)?;
    let header_size = usize::try_from(header_size).ok()?;
    let info_flags = read_u32(data, start.checked_add(8)?)?;
    let mut local_base = None;
    if info_flags & LINK_INFO_LOCAL_BASE_PATH != 0 {
        let base = if header_size >= 0x24 {
            let offset = usize::try_from(read_u32(data, start.checked_add(28)?)?).ok()?;
            if offset == 0 {
                None
            } else {
                read_utf16z(data, start.checked_add(offset)?, end).map(PathBuf::from)
            }
        } else {
            None
        };
        let base = base.or_else(|| {
            let offset = usize::try_from(read_u32(data, start.checked_add(16)?)?).ok()?;
            read_ansiz(data, start.checked_add(offset)?, end)
                .filter(|text| !text.is_empty())
                .map(PathBuf::from)
        });
        if let Some(base) = base {
            let suffix = if header_size >= 0x24 {
                let offset = usize::try_from(read_u32(data, start.checked_add(32)?)?).ok()?;
                if offset == 0 {
                    None
                } else {
                    read_utf16z(data, start.checked_add(offset)?, end)
                }
            } else {
                None
            };
            let suffix = suffix.or_else(|| {
                let offset = usize::try_from(read_u32(data, start.checked_add(24)?)?).ok()?;
                read_ansiz(data, start.checked_add(offset)?, end)
            });
            let mut target = base.into_os_string();
            if let Some(suffix) = suffix {
                target.push(suffix);
            }
            local_base = Some(PathBuf::from(target));
        }
    }
    Some((local_base, end))
}

/// Finds an `EnvironmentVariableDataBlock` after the string data and expands it.
#[cfg(any(windows, test))]
fn find_environment_target(data: &[u8], mut cursor: usize) -> Option<PathBuf> {
    while cursor.checked_add(8)? <= data.len() {
        let size = usize::try_from(read_u32(data, cursor)?).ok()?;
        if size < 4 {
            break;
        }
        let end = cursor.checked_add(size)?;
        if end > data.len() {
            break;
        }
        if read_u32(data, cursor.checked_add(4)?)? == LNK_ENVIRONMENT_BLOCK
            && size >= LNK_ENVIRONMENT_BLOCK_SIZE
        {
            let start = cursor.checked_add(8)?;
            let unicode_slice = data.get(start.checked_add(260)?..start.checked_add(260 + 520)?)?;
            let text = read_utf16_bytes(unicode_slice)
                .filter(|text| !text.is_empty())
                .or_else(|| {
                    let ansi_slice = data.get(start..start.checked_add(260)?)?;
                    let end = ansi_slice
                        .iter()
                        .position(|&byte| byte == 0)
                        .unwrap_or(ansi_slice.len());
                    Some(String::from_utf8_lossy(&ansi_slice[..end]).into_owned())
                })
                .filter(|text| !text.is_empty())?;
            let expanded = expand_env(&text);
            if !expanded.is_empty() {
                return Some(PathBuf::from(expanded));
            }
        }
        cursor = end;
    }
    None
}

/// Expands `%NAME%` references with the backend process environment.
#[cfg(any(windows, test))]
fn expand_env(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            out.push('%');
            out.push_str(after);
            return out;
        };
        let name = &after[..end];
        if let Ok(value) = std::env::var(name) {
            out.push_str(&value);
        } else {
            out.push('%');
            out.push_str(name);
            out.push('%');
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Decodes a counted string whose characters were stored as UTF-16 or ANSI.
#[cfg(any(windows, test))]
fn decode_counted(bytes: &[u8], unicode: bool) -> Option<String> {
    if unicode {
        read_utf16_bytes(bytes)
    } else {
        Some(String::from_utf8_lossy(bytes).into_owned())
    }
}

/// Decodes a NUL-terminated UTF-16LE string below `end`.
#[cfg(any(windows, test))]
fn read_utf16z(data: &[u8], start: usize, end: usize) -> Option<String> {
    let slice = data.get(start..end.min(data.len()))?;
    read_utf16_bytes(slice)
}

/// Decodes UTF-16LE bytes up to the first NUL unit.
#[cfg(any(windows, test))]
fn read_utf16_bytes(bytes: &[u8]) -> Option<String> {
    let mut units = Vec::new();
    for chunk in bytes.as_chunks::<2>().0 {
        let unit = u16::from_le_bytes(*chunk);
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    String::from_utf16(&units).ok()
}

/// Decodes a NUL-terminated ANSI string below `end`.
#[cfg(any(windows, test))]
fn read_ansiz(data: &[u8], start: usize, end: usize) -> Option<String> {
    let slice = data.get(start..end.min(data.len()))?;
    let length = slice
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(slice.len());
    Some(String::from_utf8_lossy(&slice[..length]).into_owned())
}

/// Reads a little-endian `u16` at `offset`.
#[cfg(any(windows, test))]
fn read_u16(data: &[u8], offset: usize) -> Option<u16> {
    let bytes: [u8; 2] = data.get(offset..offset.checked_add(2)?)?.try_into().ok()?;
    Some(u16::from_le_bytes(bytes))
}

/// Reads a little-endian `u32` at `offset`.
#[cfg(any(windows, test))]
fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(offset..offset.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::{browse, parse_lnk};
    use rin_core::DirectoryEntryKind;
    use std::fs;
    use std::path::Path;
    use tempfile::tempdir;

    #[test]
    fn lists_directories_before_files_sorted_by_name() {
        let root = tempdir().expect("temp dir");
        fs::create_dir(root.path().join("Beta")).expect("creates dir");
        fs::create_dir(root.path().join("alpha")).expect("creates dir");
        fs::write(root.path().join("Note.txt"), b"x").expect("writes file");
        fs::write(root.path().join("app.txt"), b"x").expect("writes file");

        let view = browse(Some(root.path()), None).expect("browses home");
        assert_eq!(view.path, root.path());
        assert_eq!(view.parent, root.path().parent().map(Path::to_path_buf));
        let names: Vec<(&str, DirectoryEntryKind)> = view
            .entries
            .iter()
            .map(|entry| (entry.name.as_str(), entry.kind))
            .collect();
        assert_eq!(
            names,
            vec![
                ("alpha", DirectoryEntryKind::Dir),
                ("Beta", DirectoryEntryKind::Dir),
                ("app.txt", DirectoryEntryKind::File),
                ("Note.txt", DirectoryEntryKind::File),
            ]
        );
        assert!(view.entries.iter().all(|entry| !entry.is_link));
    }

    #[test]
    fn reports_missing_file_and_relative_paths_clearly() {
        let root = tempdir().expect("temp dir");
        let file = root.path().join("note.txt");
        fs::write(&file, b"x").expect("writes file");

        let missing = browse(Some(root.path()), Some(&root.path().join("missing")))
            .expect_err("missing path fails");
        assert!(missing.contains("Cannot open"), "{missing}");
        let not_dir = browse(Some(root.path()), Some(&file)).expect_err("file fails");
        assert!(not_dir.contains("not a directory"), "{not_dir}");
        let relative =
            browse(Some(root.path()), Some(Path::new("relative"))).expect_err("relative fails");
        assert!(relative.contains("not an absolute"), "{relative}");
        let no_home = browse(None, None).expect_err("no home fails");
        assert!(no_home.contains("home directory"), "{no_home}");
    }

    #[cfg(unix)]
    #[test]
    fn follows_symlinks_and_marks_them_as_links() {
        use std::os::unix::fs::symlink;

        let root = tempdir().expect("temp dir");
        let target = root.path().join("target");
        fs::create_dir(&target).expect("creates target");
        symlink(&target, root.path().join("link")).expect("creates symlink");
        symlink(root.path().join("missing"), root.path().join("broken")).expect("creates link");

        let view = browse(Some(root.path()), Some(root.path())).expect("browses");
        let link = view
            .entries
            .iter()
            .find(|entry| entry.name == "link")
            .expect("link entry");
        assert_eq!(link.kind, DirectoryEntryKind::Dir);
        assert!(link.is_link);
        let broken = view
            .entries
            .iter()
            .find(|entry| entry.name == "broken")
            .expect("broken entry");
        assert_eq!(broken.kind, DirectoryEntryKind::File);
        assert!(broken.is_link);
    }

    fn push_u16(bytes: &mut Vec<u8>, value: u16) {
        bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn push_u32(bytes: &mut Vec<u8>, value: u32) {
        bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn lnk_header(flags: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        push_u32(&mut bytes, 0x4c);
        bytes.extend_from_slice(&super::LNK_CLSID);
        push_u32(&mut bytes, flags);
        bytes.resize(0x4c, 0);
        bytes
    }

    fn lnk_with_link_info(base: &str, suffix: &str) -> Vec<u8> {
        let mut bytes = lnk_header(super::LNK_HAS_LINK_INFO);
        let info_size = 0x1c + base.len() + 1 + suffix.len() + 1;
        push_u32(&mut bytes, u32::try_from(info_size).expect("size"));
        push_u32(&mut bytes, 0x1c);
        push_u32(&mut bytes, super::LINK_INFO_LOCAL_BASE_PATH);
        push_u32(&mut bytes, 0x1c);
        push_u32(&mut bytes, 0x1c);
        push_u32(&mut bytes, 0x1c);
        push_u32(
            &mut bytes,
            u32::try_from(0x1c + base.len() + 1).expect("suffix offset"),
        );
        bytes.extend_from_slice(base.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(suffix.as_bytes());
        bytes.push(0);
        bytes
    }

    #[test]
    fn parses_local_base_path_and_common_suffix() {
        let link = lnk_with_link_info(r"C:\work", r"\project");
        let parsed = parse_lnk(&link).expect("parses shortcut");
        assert_eq!(
            parsed.local_base.as_deref(),
            Some(Path::new(r"C:\work\project"))
        );
        assert!(parsed.relative.is_none());
        assert!(parsed.environment_target.is_none());
        assert!(parse_lnk(b"not a shortcut").is_none());
    }

    #[test]
    fn parses_relative_path_string_data() {
        let mut bytes = lnk_header(super::LNK_HAS_RELATIVE_PATH | super::LNK_IS_UNICODE);
        let relative = "..\\target";
        push_u16(&mut bytes, u16::try_from(relative.len()).expect("count"));
        for unit in relative.encode_utf16() {
            push_u16(&mut bytes, unit);
        }
        let parsed = parse_lnk(&bytes).expect("parses shortcut");
        assert_eq!(parsed.relative.as_deref(), Some(Path::new("..\\target")));
    }

    #[cfg(windows)]
    #[test]
    fn classifies_shortcut_to_directory_as_link() {
        let root = tempdir().expect("temp dir");
        let target = root.path().join("target");
        fs::create_dir(&target).expect("creates target");
        let base = target.display().to_string();
        fs::write(root.path().join("go.lnk"), lnk_with_link_info(&base, ""))
            .expect("writes shortcut");
        let view = browse(Some(root.path()), Some(root.path())).expect("browses");
        let shortcut = view
            .entries
            .iter()
            .find(|entry| entry.name == "go.lnk")
            .expect("shortcut entry");
        assert_eq!(shortcut.kind, DirectoryEntryKind::Dir);
        assert!(shortcut.is_link);
        assert_eq!(shortcut.path, target);
    }
}
