//! Attachment domain types shared by the session document, wire protocol and backend.

use serde::{Deserialize, Serialize};
use std::path::Path;

/// Files smaller than this many bytes are copied into the CAS; larger files
/// keep their absolute path.
pub const ATTACHMENT_CAS_LIMIT: u64 = 2 * 1024 * 1024;

/// Largest attachment preview the backend sends over one frame.
pub const ATTACHMENT_PREVIEW_MAX_BYTES: usize = 8 * 1024 * 1024;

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

/// Encoded bytes of one attachment served to a frontend for preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentPreview {
    /// Encoded file bytes.
    pub bytes: Vec<u8>,
    /// Media type recognized from the file extension, when known.
    #[serde(default)]
    pub media_type: Option<String>,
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

#[cfg(test)]
mod tests {
    use super::image_media_type;
    use std::path::Path;

    #[test]
    fn recognizes_image_media_types() {
        assert_eq!(image_media_type(Path::new("a.PNG")), Some("image/png"));
        assert_eq!(image_media_type(Path::new("a.jpeg")), Some("image/jpeg"));
        assert_eq!(image_media_type(Path::new("a.svg")), None);
        assert_eq!(image_media_type(Path::new("notes.txt")), None);
    }
}
