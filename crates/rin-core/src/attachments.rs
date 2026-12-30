//! Attachment domain types shared by the session document, wire protocol and backend.

use serde::{Deserialize, Serialize};
use std::ops::Range;
use std::path::Path;

/// Files smaller than this many bytes are copied into the CAS; larger files
/// keep their absolute path.
pub const ATTACHMENT_CAS_LIMIT: u64 = 2 * 1024 * 1024;

/// Largest attachment preview the backend sends over one frame.
pub const ATTACHMENT_PREVIEW_MAX_BYTES: usize = 8 * 1024 * 1024;

/// Number of hex digits in an attachment id.
pub const ATTACHMENT_ID_LEN: usize = 7;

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
    /// Short content hash that names the attachment in the input box.
    #[serde(default)]
    pub id: String,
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

/// One `@id` reference to an attachment inside message text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentRef {
    /// UTF-8 byte range of the reference, including the leading `@`.
    pub range: Range<usize>,
    /// Attachment id without the `@`.
    pub id: String,
}

/// Finds `@id` attachment references in text.
///
/// A reference is an `@` followed by exactly [`ATTACHMENT_ID_LEN`] lowercase
/// hex digits that do not end in another alphanumeric character, and the `@`
/// itself must not follow an alphanumeric character.
#[must_use]
pub fn attachment_refs(text: &str) -> Vec<AttachmentRef> {
    let bytes = text.as_bytes();
    let mut refs = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let end = index + 1 + ATTACHMENT_ID_LEN;
        if bytes[index] == b'@'
            && (index == 0 || !bytes[index - 1].is_ascii_alphanumeric())
            && bytes
                .get(end)
                .is_none_or(|next| !next.is_ascii_alphanumeric())
            && let Some(id) = text.get(index + 1..end)
            && id
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            refs.push(AttachmentRef {
                range: index..end,
                id: id.to_string(),
            });
            index = end;
        } else {
            index += 1;
        }
    }
    refs
}

/// Returns the distinct attachment ids referenced in text, in first appearance order.
#[must_use]
pub fn referenced_attachment_ids(text: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for reference in attachment_refs(text) {
        if !ids.contains(&reference.id) {
            ids.push(reference.id);
        }
    }
    ids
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
    use super::{attachment_refs, image_media_type, referenced_attachment_ids};
    use std::path::Path;

    #[test]
    fn recognizes_image_media_types() {
        assert_eq!(image_media_type(Path::new("a.PNG")), Some("image/png"));
        assert_eq!(image_media_type(Path::new("a.jpeg")), Some("image/jpeg"));
        assert_eq!(image_media_type(Path::new("a.svg")), None);
        assert_eq!(image_media_type(Path::new("notes.txt")), None);
    }

    #[test]
    fn finds_attachment_references_in_text() {
        let refs =
            attachment_refs("see @a1b2c3d and @a1b2c3d, not @a1b2c3 or @A1B2C3D or x@a1b2c3d");
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0].id, "a1b2c3d");
        assert_eq!(refs[0].range, 4..12);
        assert_eq!(refs[1].range, 17..25);
        assert_eq!(refs[0].id, refs[1].id);
        assert_eq!(
            referenced_attachment_ids("@a1b2c3d @0123456 @a1b2c3d"),
            vec!["a1b2c3d".to_string(), "0123456".to_string()]
        );
        assert_eq!(attachment_refs("@a1b2c3d0 @b2c3d4e").len(), 1);
        assert_eq!(attachment_refs("@a1b2c3d").len(), 1);
    }
}
