//! Opening context loading from a built-in prompt, global and project `AGENTS.md` files, skill indexes and MCP tools.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::directories::is_ssh_directory;
use crate::document::{Element, ElementKind};
use crate::mcp;

/// File name of a skill entry inside a skill folder.
const SKILL_FILE: &str = "SKILL.md";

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

impl Skill {
    /// Reads the skill Markdown file.
    ///
    /// # Errors
    ///
    /// Returns an I/O error when the skill file cannot be read.
    pub fn content(&self) -> io::Result<String> {
        fs::read_to_string(&self.path)
    }
}

/// Built-in system prompt added before loaded project instructions.
const DEFAULT_PROMPT: &str = include_str!("../../../DEFAULT_PROMPT.md");

/// Front matter keys read from a skill file.
#[derive(Default, Deserialize)]
struct SkillFrontMatter {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

/// Builds opening system elements from the built-in prompt, global files and associated projects.
///
/// Order follows the opening layout: the built-in prompt, global `AGENTS.md`,
/// project `AGENTS.md` files, the global skill index, project skill indexes,
/// then the tools of reachable MCP servers. SSH addresses are skipped. Missing
/// or blank files and failed MCP connections produce no element.
///
/// # Errors
///
/// Returns an I/O error when an existing file or directory cannot be read.
pub fn build_opening(projects: &[String], home: Option<&Path>) -> io::Result<Vec<Element>> {
    let mut elements = vec![Element::new(
        ElementKind::System,
        None,
        DEFAULT_PROMPT.trim().to_string(),
    )];
    if let Some(home) = home
        && let Some(body) = read_optional(&home.join(".agents").join("AGENTS.md"))?
    {
        elements.push(Element::new(
            ElementKind::System,
            None,
            agents_body(&body, None),
        ));
    }
    for project in projects {
        if is_ssh_directory(project) {
            continue;
        }
        if let Some(body) = read_optional(&Path::new(project).join("AGENTS.md"))? {
            elements.push(Element::new(
                ElementKind::System,
                None,
                agents_body(&body, Some(Path::new(project))),
            ));
        }
    }
    if let Some(home) = home
        && let Some(index) = skill_index(&home.join(".agents").join("skills"), true)?
    {
        elements.push(Element::new(ElementKind::Skills, None, index));
    }
    for project in projects {
        if is_ssh_directory(project) {
            continue;
        }
        if let Some(index) = skill_index(&Path::new(project).join(".agents").join("skills"), false)?
        {
            elements.push(Element::new(ElementKind::Skills, None, index));
        }
    }
    let bindings = mcp::bindings(projects, home);
    if !bindings.is_empty() {
        elements.push(Element::new(
            ElementKind::Mcp,
            None,
            mcp::listing(&bindings),
        ));
    }
    Ok(elements)
}

/// Builds opening elements for one local project directory.
///
/// Reads `<project>/AGENTS.md` as a system element and indexes skills under
/// `<project>/.agents/skills`.
///
/// # Errors
///
/// Returns an I/O error when an existing file or directory cannot be read.
pub fn build_project_opening(project_root: &Path) -> io::Result<Vec<Element>> {
    let mut elements = Vec::new();
    if let Some(body) = read_optional(&project_root.join("AGENTS.md"))? {
        elements.push(Element::new(
            ElementKind::System,
            None,
            agents_body(&body, Some(project_root)),
        ));
    }
    if let Some(index) = skill_index(&project_root.join(".agents").join("skills"), false)? {
        elements.push(Element::new(ElementKind::Skills, None, index));
    }
    Ok(elements)
}

/// Lists global and project skills in opening order.
///
/// Global skills come first, then each local project in association order.
/// SSH projects are skipped. Missing skills directories yield no skills.
///
/// # Errors
///
/// Returns an I/O error when an existing skills directory or skill file cannot
/// be read.
pub fn list_skills(projects: &[String], home: Option<&Path>) -> io::Result<Vec<Skill>> {
    let mut skills = Vec::new();
    if let Some(home) = home {
        skills.extend(read_skills(&home.join(".agents").join("skills"))?);
    }
    for project in projects {
        if is_ssh_directory(project) {
            continue;
        }
        skills.extend(read_skills(
            &Path::new(project).join(".agents").join("skills"),
        )?);
    }
    Ok(skills)
}

fn agents_body(body: &str, project: Option<&Path>) -> String {
    project.map_or_else(
        || {
            format!(
                "{body}\n\nThese are global `AGENTS.md` rules. Follow them in every directory."
            )
        },
        |project| {
            format!(
                "{body}\n\nThese are `AGENTS.md` rules for `{}`. Follow them within that directory.",
                project.display()
            )
        },
    )
}

fn skill_index(skills_dir: &Path, global: bool) -> io::Result<Option<String>> {
    let skills = read_skills(skills_dir)?;
    if skills.is_empty() {
        return Ok(None);
    }
    let body = skills
        .into_iter()
        .map(|skill| {
            if skill.description.is_empty() {
                format!("- `{}` (`{}`)", skill.name, skill.path.display())
            } else {
                format!(
                    "- `{}`: {} (`{}`)",
                    skill.name,
                    skill.description,
                    skill.path.display()
                )
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let scope = if global {
        "and are available in every directory"
    } else {
        "and are available in that project"
    };
    let origin = if global { "global" } else { "project" };
    Ok(Some(format!(
        "{body}\n\nThese skills come from the {origin} skills directory `{}` {scope}.",
        skills_dir.display()
    )))
}

fn read_skills(skills_dir: &Path) -> io::Result<Vec<Skill>> {
    let entries = match fs::read_dir(skills_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut skills = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        let skill_file = if file_type.is_dir() {
            let candidate = path.join(SKILL_FILE);
            if !candidate.is_file() {
                continue;
            }
            candidate
        } else if file_type.is_file() && has_markdown_extension(&path) {
            path
        } else {
            continue;
        };
        let text = fs::read_to_string(&skill_file)?;
        let meta = skill_meta(&text);
        let folder = entry.file_name().to_string_lossy().into_owned();
        let fallback = skill_file
            .file_stem()
            .map_or(folder, |stem| stem.to_string_lossy().into_owned());
        let name = meta
            .name
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or(fallback);
        let description = meta
            .description
            .map_or_else(String::new, |value| value.trim().to_string());
        skills.push(Skill {
            name,
            description,
            path: skill_file,
        });
    }
    skills.sort_by_key(|skill| skill.name.to_lowercase());
    Ok(skills)
}

fn has_markdown_extension(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
}

fn skill_meta(text: &str) -> SkillFrontMatter {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(rest) = text.strip_prefix("---") else {
        return SkillFrontMatter::default();
    };
    let Some(rest) = rest
        .strip_prefix("\r\n")
        .or_else(|| rest.strip_prefix('\n'))
    else {
        return SkillFrontMatter::default();
    };
    let Some((yaml, _)) = rest.split_once("\n---") else {
        return SkillFrontMatter::default();
    };
    match serde_yaml::from_str(yaml) {
        Ok(meta) => meta,
        Err(error) => {
            eprintln!("rin: skipped unreadable skill front matter: {error}");
            SkillFrontMatter::default()
        }
    }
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
    use super::{DEFAULT_PROMPT, build_opening, build_project_opening, list_skills};
    use crate::document::ElementKind;
    use std::fs;
    use std::path::Path;
    use tempfile::tempdir;

    #[test]
    fn starts_with_the_builtin_prompt() {
        let elements = build_opening(&[], None).expect("opening");
        assert_eq!(elements.len(), 1);
        assert_eq!(elements[0].kind, ElementKind::System);
        assert_eq!(elements[0].round, None);
        assert_eq!(elements[0].body, DEFAULT_PROMPT.trim());
        assert!(!elements[0].body.contains("Rin"));
    }

    fn write_skill(root: &Path, name: &str, description: &str) {
        let dir = root.join(".agents").join("skills").join(name);
        fs::create_dir_all(&dir).expect("skill dir");
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {description}\n---\n\n# {name}\n"),
        )
        .expect("writes skill");
    }

    #[test]
    fn loads_global_then_project_agents() {
        let root = tempdir().expect("temp dir");
        let home = root.path().join("home");
        let project = root.path().join("project");
        fs::create_dir_all(home.join(".agents")).expect("home dirs");
        fs::create_dir_all(&project).expect("project dir");
        fs::write(home.join(".agents").join("AGENTS.md"), "global rules\n").expect("write");
        fs::write(project.join("AGENTS.md"), "project rules\n").expect("write");

        let elements =
            build_opening(&[project.display().to_string()], Some(&home)).expect("opening");
        assert_eq!(elements.len(), 3);
        assert_eq!(elements[0].kind, ElementKind::System);
        assert_eq!(elements[0].round, None);
        assert_eq!(elements[0].body, DEFAULT_PROMPT.trim());
        assert!(elements[1].body.starts_with("global rules"));
        assert!(
            elements[1]
                .body
                .contains("global `AGENTS.md` rules. Follow them in every directory.")
        );
        assert!(elements[2].body.starts_with("project rules"));
        assert!(
            elements[2]
                .body
                .contains(&format!("`AGENTS.md` rules for `{}`", project.display()))
        );
        assert!(
            elements[2]
                .body
                .contains("Follow them within that directory.")
        );

        let project_only = build_project_opening(&project).expect("project opening");
        assert_eq!(project_only.len(), 1);
        assert!(project_only[0].body.starts_with("project rules"));
        assert!(
            project_only[0]
                .body
                .contains("Follow them within that directory.")
        );
    }

    #[test]
    fn orders_agents_before_skills() {
        let root = tempdir().expect("temp dir");
        let home = root.path().join("home");
        let project = root.path().join("project");
        fs::create_dir_all(home.join(".agents")).expect("home dirs");
        fs::create_dir_all(&project).expect("project dir");
        fs::write(home.join(".agents").join("AGENTS.md"), "global rules\n").expect("write");
        fs::write(project.join("AGENTS.md"), "project rules\n").expect("write");
        write_skill(&home, "beta", "Global beta skill");
        write_skill(&project, "alpha", "Project alpha skill");

        let elements =
            build_opening(&[project.display().to_string()], Some(&home)).expect("opening");
        assert_eq!(elements.len(), 5);
        assert_eq!(elements[0].kind, ElementKind::System);
        assert_eq!(elements[1].kind, ElementKind::System);
        assert_eq!(elements[2].kind, ElementKind::System);
        assert_eq!(elements[3].kind, ElementKind::Skills);
        assert!(elements[3].body.contains("`beta`: Global beta skill"));
        assert!(elements[3].body.contains("global skills directory"));
        assert!(
            elements[3]
                .body
                .contains(&home.join(".agents").join("skills").display().to_string())
        );
        assert_eq!(elements[4].kind, ElementKind::Skills);
        assert!(elements[4].body.contains("`alpha`: Project alpha skill"));
        assert!(elements[4].body.contains("project skills directory"));
        assert!(
            elements[4]
                .body
                .contains(&project.join(".agents").join("skills").display().to_string())
        );
    }

    #[test]
    fn lists_skills_with_paths_and_content() {
        let root = tempdir().expect("temp dir");
        let home = root.path().join("home");
        let project = root.path().join("project");
        write_skill(&home, "beta", "Global beta skill");
        write_skill(&project, "alpha", "Project alpha skill");

        let skills = list_skills(&[project.display().to_string()], Some(&home)).expect("skills");
        let names: Vec<&str> = skills.iter().map(|skill| skill.name.as_str()).collect();
        assert_eq!(names, vec!["beta", "alpha"]);
        assert_eq!(skills[0].description, "Global beta skill");
        assert_eq!(skills[1].description, "Project alpha skill");
        assert!(skills[0].path.ends_with("beta/SKILL.md"));
        assert!(skills[1].content().expect("content").contains("# alpha"));

        let empty = list_skills(&[], None).expect("no skills");
        assert_eq!(empty, Vec::new());
    }

    #[test]
    fn skips_missing_and_blank_files_and_ssh_projects() {
        let root = tempdir().expect("temp dir");
        let project = root.path().join("project");
        fs::create_dir_all(&project).expect("project dir");
        fs::write(project.join("AGENTS.md"), "  \n").expect("write");

        let elements = build_opening(
            &[
                project.display().to_string(),
                "ssh://catil@box/var/rin".to_string(),
            ],
            None,
        )
        .expect("opening");
        assert_eq!(elements.len(), 1);
        assert_eq!(elements[0].body, DEFAULT_PROMPT.trim());
    }
}
