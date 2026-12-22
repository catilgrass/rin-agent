//! Attachment capture: file classification and content-addressed storage.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Files smaller than this many bytes are copied into the CAS; larger files
/// keep their absolute path.
pub const ATTACHMENT_CAS_LIMIT: u64 = 2 * 1024 * 1024;

/// Whether an attachment enters the model as an image or as a referenced file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKind {
    /// An image sent to vision models and previewed in the interface.
    Image,
    /// A file the file tools may read and write.
    File,
}

/// One file or image attached to a context element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// Image or file.
    pub kind: AttachmentKind,
    /// Display name, usually the source file name.
    pub name: String,
    /// CAS path for small files, or the absolute source path for files at or
    /// above [`ATTACHMENT_CAS_LIMIT`].
    pub path: String,
    /// Media type for images, when recognized.
    #[serde(default)]
    pub media_type: Option<String>,
}

impl Attachment {
    /// Returns whether this attachment is an image.
    #[must_use]
    pub const fn is_image(&self) -> bool {
        matches!(self.kind, AttachmentKind::Image)
    }
}

/// Captures one existing file as an attachment.
///
/// Files under [`ATTACHMENT_CAS_LIMIT`] are copied into the CAS under
/// `<cas>/<hash prefix>/<hash><extension>`; larger files keep their absolute
/// path. Images with a recognized extension carry their media type.
///
/// # Errors
///
/// Returns an error message when the path is not a file, cannot be read or the
/// CAS copy cannot be written.
pub fn attach_file(source: &Path) -> Result<Attachment, String> {
    attach_file_in(source, crate::paths::cas_dir().as_deref())
}

/// Returns the media type of an image path by extension, when recognized.
#[must_use]
pub fn image_media_type(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?;
    match extension.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

fn attach_file_in(source: &Path, cas: Option<&Path>) -> Result<Attachment, String> {
    let metadata = fs::metadata(source)
        .map_err(|error| format!("Cannot attach `{}`: {error}", source.display()))?;
    if !metadata.is_file() {
        return Err(format!("`{}` is not a file.", source.display()));
    }
    let name = source.file_name().map_or_else(
        || source.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let media_type = image_media_type(source).map(str::to_string);
    let kind = media_type
        .as_ref()
        .map_or(AttachmentKind::File, |_| AttachmentKind::Image);
    let path = if metadata.len() < ATTACHMENT_CAS_LIMIT {
        let cas = cas.ok_or_else(|| "Cannot locate the attachment cache directory.".to_string())?;
        store_in_cas(source, cas)?
    } else {
        let canonical = fs::canonicalize(source)
            .map_err(|error| format!("Cannot resolve `{}`: {error}", source.display()))?;
        plain_path(&canonical)
    };
    Ok(Attachment {
        kind,
        name,
        path,
        media_type,
    })
}

fn store_in_cas(source: &Path, cas: &Path) -> Result<String, String> {
    let bytes =
        fs::read(source).map_err(|error| format!("Cannot read `{}`: {error}", source.display()))?;
    let digest = hex_digest(&bytes);
    let prefix = digest.get(..2).unwrap_or(&digest);
    let directory: PathBuf = cas.join(prefix);
    fs::create_dir_all(&directory)
        .map_err(|error| format!("Cannot create `{}`: {error}", directory.display()))?;
    let target = directory.join(format!("{digest}{}", cas_extension(source)));
    if !target.exists() {
        fs::write(&target, &bytes)
            .map_err(|error| format!("Cannot write `{}`: {error}", target.display()))?;
    }
    Ok(plain_path(&target))
}

fn hex_digest(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        write!(out, "{byte:02x}").unwrap_or(());
    }
    out
}

fn cas_extension(source: &Path) -> String {
    let Some(extension) = source.extension().and_then(|value| value.to_str()) else {
        return String::new();
    };
    let extension: String = extension
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(16)
        .collect::<String>()
        .to_ascii_lowercase();
    if extension.is_empty() {
        String::new()
    } else {
        format!(".{extension}")
    }
}

fn plain_path(path: &Path) -> String {
    let text = path.display().to_string();
    text.strip_prefix(r"\\?\UNC\").map_or_else(
        || text.strip_prefix(r"\\?\").unwrap_or(&text).to_string(),
        |unc| format!(r"\\{unc}"),
    )
}

#[cfg(test)]
mod tests {
    use super::{
        ATTACHMENT_CAS_LIMIT, AttachmentKind, attach_file_in, image_media_type, plain_path,
    };
    use std::fs;
    use std::path::Path;
    use tempfile::tempdir;

    #[test]
    fn classifies_supported_image_extensions() {
        assert_eq!(image_media_type(Path::new("a.PNG")), Some("image/png"));
        assert_eq!(image_media_type(Path::new("a.jpeg")), Some("image/jpeg"));
        assert_eq!(image_media_type(Path::new("a.svg")), None);
        assert_eq!(image_media_type(Path::new("notes.txt")), None);
    }

    #[test]
    fn copies_small_files_into_the_cas_once() {
        let root = tempdir().expect("temp dir");
        let cas = root.path().join("cas");
        let source = root.path().join("shot.png");
        let bytes = b"\x89PNG\r\n\x1a\n";
        fs::write(&source, bytes).expect("writes source");

        let first = attach_file_in(&source, Some(&cas)).expect("attaches");
        let second = attach_file_in(&source, Some(&cas)).expect("attaches again");
        assert_eq!(first.kind, AttachmentKind::Image);
        assert_eq!(first.media_type.as_deref(), Some("image/png"));
        assert_eq!(first.name, "shot.png");
        assert_eq!(first.path, second.path);
        assert!(Path::new(&first.path).starts_with(&cas));
        assert!(
            Path::new(&first.path)
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("png"))
        );
        assert_eq!(fs::read(&first.path).expect("reads cas"), bytes);
    }

    #[test]
    fn keeps_large_files_at_their_absolute_path() {
        let root = tempdir().expect("temp dir");
        let cas = root.path().join("cas");
        let source = root.path().join("big.txt");
        let file = fs::File::create(&source).expect("creates source");
        file.set_len(ATTACHMENT_CAS_LIMIT).expect("extends source");

        let attachment = attach_file_in(&source, Some(&cas)).expect("attaches");
        assert_eq!(attachment.kind, AttachmentKind::File);
        assert_eq!(attachment.media_type, None);
        let canonical = fs::canonicalize(&source).expect("resolves source");
        assert_eq!(attachment.path, plain_path(&canonical));
        assert!(!Path::new(&attachment.path).starts_with(&cas));
    }

    #[test]
    fn rejects_non_files() {
        let root = tempdir().expect("temp dir");
        assert!(
            attach_file_in(root.path(), None)
                .expect_err("rejects directories")
                .contains("not a file")
        );
    }
}
