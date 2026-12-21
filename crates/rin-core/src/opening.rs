//! Opening context loading from global and project `AGENTS.md` files.

use crate::document::{Element, ElementKind};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Returns the user's home directory from the environment.
#[must_use]
pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

/// Builds opening system elements from global and project `AGENTS.md` files.
///
/// Global `~/.agents/AGENTS.md` comes before the project root `AGENTS.md`.
/// Missing or blank files are skipped, and each file becomes its own element.
///
/// # Errors
///
/// Returns an I/O error when an existing file cannot be read.
pub fn build_opening(project_root: Option<&Path>, home: Option<&Path>) -> io::Result<Vec<Element>> {
    let mut elements = Vec::new();
    if let Some(home) = home {
        let path = home.join(".agents").join("AGENTS.md");
        if let Some(body) = read_optional(&path)? {
            elements.push(Element::new(ElementKind::System, None, body));
        }
    }
    if let Some(project_root) = project_root {
        let path = project_root.join("AGENTS.md");
        if let Some(body) = read_optional(&path)? {
            elements.push(Element::new(ElementKind::System, None, body));
        }
    }
    Ok(elements)
}

fn read_optional(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => {
            let trimmed = text.trim();
            Ok((!trimmed.is_empty()).then(|| trimmed.to_string()))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::build_opening;
    use crate::document::ElementKind;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn loads_global_then_project_agents() {
        let root = tempdir().expect("temp dir");
        let home = root.path().join("home");
        let project = root.path().join("project");
        fs::create_dir_all(home.join(".agents")).expect("home dirs");
        fs::create_dir_all(&project).expect("project dir");
        fs::write(home.join(".agents").join("AGENTS.md"), "global rules\n").expect("write");
        fs::write(project.join("AGENTS.md"), "project rules\n").expect("write");

        let elements = build_opening(Some(&project), Some(&home)).expect("opening");
        assert_eq!(elements.len(), 2);
        assert_eq!(elements[0].kind, ElementKind::System);
        assert_eq!(elements[0].round, None);
        assert_eq!(elements[0].body, "global rules");
        assert_eq!(elements[1].body, "project rules");
    }

    #[test]
    fn skips_missing_and_blank_files() {
        let root = tempdir().expect("temp dir");
        let project = root.path().join("project");
        fs::create_dir_all(&project).expect("project dir");
        fs::write(project.join("AGENTS.md"), "  \n").expect("write");

        let elements = build_opening(Some(&project), None).expect("opening");
        assert_eq!(elements, Vec::new());
    }
}
