//! Attachment capture into the content-addressed store.

use std::fmt::Write as _;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use rin_core::attachments::{ATTACHMENT_CAS_LIMIT, Attachment, AttachmentKind, image_media_type};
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

fn attach_image_bytes_in(bytes: &[u8], cas: Option<&Path>) -> Result<Attachment, String> {
    let (bytes, extension, media_type) = normalize_image_bytes(bytes)?;
    let cas = cas.ok_or_else(|| "Cannot locate the attachment cache directory.".to_string())?;
    let (digest, path) = store_bytes_in_cas(&bytes, extension, cas)?;
    let short = digest.get(..8).unwrap_or(&digest);
    Ok(Attachment {
        kind: AttachmentKind::Image,
        name: format!("clipboard-{short}.{extension}"),
        path,
        media_type: Some(media_type.to_string()),
    })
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

fn store_in_cas(source: &Path, cas: &Path) -> Result<String, String> {
    let bytes =
        fs::read(source).map_err(|error| format!("Cannot read `{}`: {error}", source.display()))?;
    let extension = source
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    let (_, path) = store_bytes_in_cas(&bytes, extension, cas)?;
    Ok(path)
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
    use super::{attach_file_in, attach_image_bytes_in, plain_path};
    use rin_core::AttachmentKind;
    use rin_core::attachments::ATTACHMENT_CAS_LIMIT;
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
