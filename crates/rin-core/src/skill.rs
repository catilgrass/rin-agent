//! Skill summary type shared by the wire protocol and frontends.

use std::path::PathBuf;

/// One skill discovered in a skills directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    /// Skill name from front matter, or its folder or file name.
    pub name: String,
    /// Short description from the skill front matter.
    pub description: String,
    /// Path to the skill Markdown file.
    pub path: PathBuf,
}
