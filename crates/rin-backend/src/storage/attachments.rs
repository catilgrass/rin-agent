//! Attachment capture into the content-addressed store.

use std::fmt::Write as _;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use rin_core::attachments::{
    ATTACHMENT_CAS_LIMIT, ATTACHMENT_ID_LEN, ATTACHMENT_PREVIEW_MAX_BYTES, Attachment,
    AttachmentKind, AttachmentPreview, image_media_type,
};
use sha2::{Digest, Sha256};

use super::Storage;
use super::atomic::write_atomic;

/// Captures one existing file as an attachment using backend storage.
pub fn attach_file(storage: &Storage, source: &Path) -> Result<Attachment, String> {
    attach_file_in(source, storage.cas_dir())
}

/// Captures encoded image bytes as an image attachment using backend storage.
pub fn attach_image_bytes(storage: &Storage, bytes: &[u8]) -> Result<Attachment, String> {
    attach_image_bytes_in(bytes, storage.cas_dir())
}

/// Captures uploaded file bytes as an attachment using backend storage.
///
/// Uploaded files always enter the CAS because a path on the frontend device
/// does not exist on a remote backend.
///
/// # Errors
///
/// Returns a message when the CAS directory is unknown or writing fails.
pub fn attach_upload(storage: &Storage, name: &str, bytes: &[u8]) -> Result<Attachment, String> {
    attach_upload_in(name, bytes, storage.cas_dir())
}

/// Captures pasted text as a text attachment stored in the CAS.
///
/// # Errors
///
/// Returns a message when the CAS directory is unknown or writing fails.
pub fn attach_text(storage: &Storage, text: &str) -> Result<Attachment, String> {
    let cas = storage
        .cas_dir()
        .ok_or_else(|| "Cannot locate the attachment cache directory.".to_string())?;
    let (digest, path) = store_bytes_in_cas(text.as_bytes(), "md", cas)?;
    let short = digest.get(..8).unwrap_or(&digest);
    Ok(Attachment {
        id: short_id(&digest),
        kind: AttachmentKind::File,
        name: format!("clipboard-{short}.md"),
        path,
        media_type: None,
    })
}

/// Reads one cached attachment inside the backend CAS for a frontend preview.
///
/// # Errors
///
/// Returns a message when the CAS directory is unknown, the path escapes the
/// cache, the file is too large for one frame, or reading fails.
pub fn preview_attachment(storage: &Storage, path: &str) -> Result<AttachmentPreview, String> {
    let cas = storage
        .cas_dir()
        .ok_or_else(|| "Cannot locate the attachment cache directory.".to_string())?;
    let cache_root = fs::canonicalize(cas)
        .map_err(|error| format!("Cannot locate the attachment cache directory: {error}"))?;
    let resolved = fs::canonicalize(Path::new(path))
        .map_err(|error| format!("Cannot read `{path}`: {error}"))?;
    if !resolved.starts_with(&cache_root) {
        return Err("Attachment is not in the backend cache.".to_string());
    }
    let metadata =
        fs::metadata(&resolved).map_err(|error| format!("Cannot read `{path}`: {error}"))?;
    if !metadata.is_file() {
        return Err(format!("`{path}` is not a file."));
    }
    if metadata.len() > ATTACHMENT_PREVIEW_MAX_BYTES as u64 {
        return Err(format!(
            "Attachment `{path}` is too large to preview ({} bytes, limit {ATTACHMENT_PREVIEW_MAX_BYTES} bytes).",
            metadata.len()
        ));
    }
    let bytes = fs::read(&resolved).map_err(|error| format!("Cannot read `{path}`: {error}"))?;
    let media_type = image_media_type(Path::new(path)).map(str::to_string);
    Ok(AttachmentPreview { bytes, media_type })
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
    let (id, path) = if metadata.len() < ATTACHMENT_CAS_LIMIT {
        let cas = cas.ok_or_else(|| "Cannot locate the attachment cache directory.".to_string())?;
        store_in_cas(source, cas)?
    } else {
        let canonical = fs::canonicalize(source)
            .map_err(|error| format!("Cannot resolve `{}`: {error}", source.display()))?;
        let path = plain_path(&canonical);
        (short_id(&hex_digest(path.as_bytes())), path)
    };
    Ok(Attachment {
        id,
        kind,
        name,
        path,
        media_type,
    })
}

fn attach_image_bytes_in(bytes: &[u8], cas: Option<&Path>) -> Result<Attachment, String> {
    let (bytes, extension, media_type) = normalize_image_bytes(bytes)?;
    let cas = cas.ok_or_else(|| "Cannot locate the attachment cache directory.".to_string())?;
    let (digest, path) = store_bytes_in_cas(&bytes, extension, cas)?;
    let short = digest.get(..8).unwrap_or(&digest);
    Ok(Attachment {
        id: short_id(&digest),
        kind: AttachmentKind::Image,
        name: format!("clipboard-{short}.{extension}"),
        path,
        media_type: Some(media_type.to_string()),
    })
}

fn attach_upload_in(name: &str, bytes: &[u8], cas: Option<&Path>) -> Result<Attachment, String> {
    let name = sanitize_upload_name(name);
    let cas = cas.ok_or_else(|| "Cannot locate the attachment cache directory.".to_string())?;
    let extension = Path::new(&name)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    let (digest, path) = store_bytes_in_cas(bytes, extension, cas)?;
    let media_type = image_media_type(Path::new(&name)).map(str::to_string);
    let kind = media_type
        .as_ref()
        .map_or(AttachmentKind::File, |_| AttachmentKind::Image);
    Ok(Attachment {
        id: short_id(&digest),
        kind,
        name,
        path,
        media_type,
    })
}

fn sanitize_upload_name(name: &str) -> String {
    let leaf = name.rsplit(['/', '\\']).next().unwrap_or_default().trim();
    if leaf.is_empty() || leaf == "." || leaf == ".." {
        "upload".to_string()
    } else {
        leaf.to_string()
    }
}

fn normalize_image_bytes(bytes: &[u8]) -> Result<(Vec<u8>, &'static str, &'static str), String> {
    let format = image::guess_format(bytes)
        .map_err(|_| "Unsupported clipboard image format.".to_string())?;
    match format {
        image::ImageFormat::Png => Ok((bytes.to_vec(), "png", "image/png")),
        image::ImageFormat::Jpeg => Ok((bytes.to_vec(), "jpg", "image/jpeg")),
        image::ImageFormat::Gif => Ok((bytes.to_vec(), "gif", "image/gif")),
        image::ImageFormat::WebP => Ok((bytes.to_vec(), "webp", "image/webp")),
        other => {
            let decoded = image::load_from_memory_with_format(bytes, other)
                .map_err(|error| format!("Cannot decode clipboard image: {error}"))?;
            let mut png = Vec::new();
            decoded
                .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
                .map_err(|error| format!("Cannot encode clipboard image: {error}"))?;
            Ok((png, "png", "image/png"))
        }
    }
}

fn store_in_cas(source: &Path, cas: &Path) -> Result<(String, String), String> {
    let bytes =
        fs::read(source).map_err(|error| format!("Cannot read `{}`: {error}", source.display()))?;
    let extension = source
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    let (digest, path) = store_bytes_in_cas(&bytes, extension, cas)?;
    Ok((short_id(&digest), path))
}

fn short_id(digest: &str) -> String {
    digest
        .get(..ATTACHMENT_ID_LEN)
        .unwrap_or(digest)
        .to_string()
}

fn store_bytes_in_cas(
    bytes: &[u8],
    extension: &str,
    cas: &Path,
) -> Result<(String, String), String> {
    let digest = hex_digest(bytes);
    let prefix = digest.get(..2).unwrap_or(&digest);
    let directory: PathBuf = cas.join(prefix);
    fs::create_dir_all(&directory)
        .map_err(|error| format!("Cannot create `{}`: {error}", directory.display()))?;
    let extension = sanitize_extension(extension);
    let suffix = if extension.is_empty() {
        String::new()
    } else {
        format!(".{extension}")
    };
    let target = directory.join(format!("{digest}{suffix}"));
    if !target.exists() {
        write_atomic(&target, bytes)
            .map_err(|error| format!("Cannot write `{}`: {error}", target.display()))?;
    }
    Ok((digest, plain_path(&target)))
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

fn sanitize_extension(extension: &str) -> String {
    extension
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(16)
        .collect::<String>()
        .to_ascii_lowercase()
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
        attach_file_in, attach_image_bytes_in, attach_text, attach_upload, attach_upload_in,
        plain_path, preview_attachment,
    };
    use crate::storage::Storage;
    use rin_core::AttachmentKind;
    use rin_core::attachments::{
        ATTACHMENT_CAS_LIMIT, ATTACHMENT_ID_LEN, ATTACHMENT_PREVIEW_MAX_BYTES,
    };
    use std::fs;
    use std::io::Cursor;
    use std::path::Path;
    use tempfile::tempdir;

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
        assert_eq!(first.id.len(), ATTACHMENT_ID_LEN);
        assert_eq!(first.id, second.id);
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
    fn uploads_bytes_into_the_cas_with_sanitized_names() {
        let root = tempdir().expect("temp dir");
        let cas = root.path().join("cas");
        let first =
            attach_upload_in("..\\pictures/Photo.PNG", b"img", Some(&cas)).expect("uploads image");
        assert_eq!(first.name, "Photo.PNG");
        assert_eq!(first.kind, AttachmentKind::Image);
        assert_eq!(first.media_type.as_deref(), Some("image/png"));
        assert!(Path::new(&first.path).starts_with(&cas));
        assert_eq!(fs::read(&first.path).expect("reads cas"), b"img");

        let second = attach_upload_in("copy.png", b"img", Some(&cas)).expect("uploads again");
        assert_eq!(first.path, second.path);
        let notes = attach_upload_in("notes.txt", b"text", Some(&cas)).expect("uploads file");
        assert_eq!(notes.kind, AttachmentKind::File);
        assert_eq!(notes.media_type, None);
        assert_eq!(
            attach_upload_in("", b"x", Some(&cas))
                .expect("uploads unnamed")
                .name,
            "upload"
        );
    }

    #[test]
    fn stores_pasted_text_as_a_cas_attachment() {
        let root = tempdir().expect("temp dir");
        let storage = Storage::from_home(root.path().to_path_buf());
        let attachment = attach_text(&storage, "notes with ;; inside").expect("attaches text");
        assert_eq!(attachment.kind, AttachmentKind::File);
        assert_eq!(attachment.media_type, None);
        assert_eq!(attachment.id.len(), ATTACHMENT_ID_LEN);
        assert!(
            attachment.name.starts_with("clipboard-"),
            "{}",
            attachment.name
        );
        assert!(
            Path::new(&attachment.name)
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("md")),
            "{}",
            attachment.name
        );
        let cas = storage.cas_dir().expect("cas dir");
        assert!(Path::new(&attachment.path).starts_with(cas));
        assert_eq!(
            fs::read(&attachment.path).expect("reads cas"),
            b"notes with ;; inside"
        );
        let again = attach_text(&storage, "notes with ;; inside").expect("attaches again");
        assert_eq!(attachment, again);
    }

    #[test]
    fn previews_only_files_inside_the_cas_under_the_size_limit() {
        let root = tempdir().expect("temp dir");
        let storage = Storage::from_home(root.path().to_path_buf());
        let attachment =
            attach_upload(&storage, "shot.png", b"\x89PNG\r\n\x1a\n").expect("uploads");
        let preview = preview_attachment(&storage, &attachment.path).expect("previews");
        assert_eq!(preview.bytes, b"\x89PNG\r\n\x1a\n");
        assert_eq!(preview.media_type.as_deref(), Some("image/png"));

        let outside = root.path().join("outside.png");
        fs::write(&outside, b"secret").expect("writes outside");
        let error = preview_attachment(&storage, &outside.display().to_string())
            .expect_err("rejects outside path");
        assert!(error.contains("not in the backend cache"), "{error}");

        let cas = storage.cas_dir().expect("cas dir");
        fs::create_dir_all(cas).expect("creates cas");
        let big = cas.join("big.png");
        let file = fs::File::create(&big).expect("creates big");
        file.set_len(u64::try_from(ATTACHMENT_PREVIEW_MAX_BYTES).expect("fits") + 1)
            .expect("extends big");
        let error =
            preview_attachment(&storage, &big.display().to_string()).expect_err("rejects big file");
        assert!(error.contains("too large"), "{error}");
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
    fn stores_clipboard_images_and_converts_bmps_to_png() {
        let root = tempdir().expect("temp dir");
        let cas = root.path().join("cas");
        let png = b"\x89PNG\r\n\x1a\n";
        let image = attach_image_bytes_in(png, Some(&cas)).expect("stores png");
        assert_eq!(image.kind, AttachmentKind::Image);
        assert_eq!(image.media_type.as_deref(), Some("image/png"));
        assert!(image.name.starts_with("clipboard-"));
        assert!(Path::new(&image.path).starts_with(&cas));
        assert_eq!(fs::read(&image.path).expect("reads cas"), png);

        let rgb = image::RgbImage::from_pixel(2, 2, image::Rgb([255, 0, 0]));
        let mut bmp = Vec::new();
        image::DynamicImage::ImageRgb8(rgb)
            .write_to(&mut Cursor::new(&mut bmp), image::ImageFormat::Bmp)
            .expect("encodes bmp");
        let converted = attach_image_bytes_in(&bmp, Some(&cas)).expect("converts bmp");
        assert_eq!(converted.media_type.as_deref(), Some("image/png"));
        assert_eq!(
            image::guess_format(&fs::read(&converted.path).expect("reads cas"))
                .expect("png format"),
            image::ImageFormat::Png
        );

        assert!(
            attach_image_bytes_in(b"not an image", Some(&cas))
                .expect_err("rejects other bytes")
                .contains("Unsupported")
        );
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
