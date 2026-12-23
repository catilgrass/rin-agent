//! Background file index for associated project directories.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use rin_core::{IndexReport, ProjectIndexReport, ProjectIndexState, is_ssh_directory};

/// Most files kept in one project index.
const MAX_FILES: usize = 8000;
/// Files larger than this are skipped during indexing.
const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// Rebuild an index at most this often when file watching is unavailable.
const REBUILD_AFTER: Duration = Duration::from_secs(3);
/// Time budget for one background index scan.
const BUILD_BUDGET: Duration = Duration::from_secs(10);
/// Quiet period after a file system change before rebuilding.
const WATCH_SETTLE: Duration = Duration::from_millis(300);

/// Directory names skipped by the indexer.
const SKIPPED_DIRS: &[&str] = &[
    ".cache",
    ".git",
    "THIRD_PARTY",
    "build",
    "node_modules",
    "target",
];

/// One indexed file.
struct IndexedFile {
    path: PathBuf,
    display: String,
}

/// Index state for one project root.
struct ProjectIndex {
    files: Vec<IndexedFile>,
    complete: bool,
    bytes: u64,
}

/// Scan progress kept while a project build is running.
#[derive(Clone, Copy, Default)]
struct BuildProgress {
    scanned_files: u32,
}

/// Cached index state and the watcher that keeps it fresh.
#[derive(Default)]
struct Entry {
    index: Option<ProjectIndex>,
    building: bool,
    dirty: bool,
    last_start: Option<Instant>,
    watcher: Option<RecommendedWatcher>,
    progress: BuildProgress,
}

/// One search result line.
pub struct SearchHit {
    /// File path shown to the model.
    pub path: String,
    /// One-based line number for content matches.
    pub line: Option<usize>,
    /// Matching line text for content matches.
    pub text: String,
}

/// Search results and whether the index was still incomplete.
pub struct SearchResult {
    /// Matches in small-directory-first order.
    pub hits: Vec<SearchHit>,
    /// Whether any index was missing, building or partial.
    pub incomplete: bool,
}

fn cache() -> &'static Mutex<HashMap<String, Entry>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock() -> MutexGuard<'static, HashMap<String, Entry>> {
    cache().lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts background indexing for projects without a fresh index.
pub fn ensure_started(projects: &[String]) {
    let mut builds = Vec::new();
    let now = Instant::now();
    for project in projects {
        if is_ssh_directory(project) {
            continue;
        }
        let key = project.clone();
        let root = PathBuf::from(project);
        let start = {
            let mut map = lock();
            let entry = map.entry(key.clone()).or_insert_with(|| Entry {
                watcher: start_watcher(key.clone(), root.clone()),
                ..Entry::default()
            });
            let stale = entry.watcher.is_none()
                && entry
                    .last_start
                    .is_none_or(|start| now.duration_since(start) >= REBUILD_AFTER);
            let start = if entry.building || !stale {
                false
            } else {
                entry.building = true;
                entry.last_start = Some(now);
                entry.progress = BuildProgress::default();
                true
            };
            drop(map);
            start
        };
        if start {
            builds.push((key, root));
        }
    }
    for (key, root) in builds {
        spawn_build(key, root);
    }
}

/// Clears cached indexes and starts rebuilding the given projects.
pub fn rebuild(projects: &[String]) {
    let mut builds = Vec::new();
    let now = Instant::now();
    for project in projects {
        if is_ssh_directory(project) {
            continue;
        }
        let key = project.clone();
        let root = PathBuf::from(project);
        let start = {
            let mut map = lock();
            let entry = map.entry(key.clone()).or_insert_with(|| Entry {
                watcher: start_watcher(key.clone(), root.clone()),
                ..Entry::default()
            });
            let start = if entry.building {
                entry.dirty = true;
                false
            } else {
                entry.building = true;
                entry.last_start = Some(now);
                entry.progress = BuildProgress::default();
                true
            };
            drop(map);
            start
        };
        if start {
            builds.push((key, root));
        }
    }
    for (key, root) in builds {
        spawn_build(key, root);
    }
}

/// Returns the current index state for the given projects.
pub fn status(projects: &[String]) -> IndexReport {
    let map = lock();
    report_from(&map, projects)
}

fn report_from(map: &HashMap<String, Entry>, projects: &[String]) -> IndexReport {
    let projects = projects
        .iter()
        .map(|project| project_report(map.get(project), project))
        .collect();
    IndexReport { projects }
}

fn project_report(entry: Option<&Entry>, project: &str) -> ProjectIndexReport {
    if is_ssh_directory(project) {
        return ProjectIndexReport {
            path: project.to_string(),
            state: ProjectIndexState::Remote,
            scanned_files: 0,
            indexed_files: 0,
            indexed_bytes: 0,
            files: Vec::new(),
        };
    }
    let Some(entry) = entry else {
        return ProjectIndexReport {
            path: project.to_string(),
            state: ProjectIndexState::Missing,
            scanned_files: 0,
            indexed_files: 0,
            indexed_bytes: 0,
            files: Vec::new(),
        };
    };
    let state = if entry.building {
        ProjectIndexState::Building
    } else {
        match &entry.index {
            Some(index) if index.complete => ProjectIndexState::Ready,
            Some(_) => ProjectIndexState::Partial,
            None => ProjectIndexState::Missing,
        }
    };
    let (indexed_files, indexed_bytes, files) = entry.index.as_ref().map_or_else(
        || (0, 0, Vec::new()),
        |index| {
            let files = index
                .files
                .iter()
                .map(|file| relative_display(project, &file.path, &file.display))
                .collect();
            (
                u32::try_from(index.files.len()).unwrap_or(u32::MAX),
                index.bytes,
                files,
            )
        },
    );
    ProjectIndexReport {
        path: project.to_string(),
        state,
        scanned_files: entry.progress.scanned_files,
        indexed_files,
        indexed_bytes,
        files,
    }
}

fn relative_display(project: &str, path: &Path, fallback: &str) -> String {
    let display = path.strip_prefix(project).map_or_else(
        |_| fallback.to_string(),
        |relative| relative.display().to_string(),
    );
    display.replace('\\', "/")
}

fn start_watcher(key: String, root: PathBuf) -> Option<RecommendedWatcher> {
    let (sender, receiver) = mpsc::channel::<()>();
    let mut watcher = notify::recommended_watcher(move |event: Result<Event, notify::Error>| {
        if let Ok(event) = event
            && matches!(
                event.kind,
                EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
            )
        {
            // A closed channel means the cache entry and its watcher were dropped.
            sender.send(()).unwrap_or(());
        }
    })
    .ok()?;
    watcher.watch(&root, RecursiveMode::Recursive).ok()?;
    std::thread::spawn(move || {
        while receiver.recv().is_ok() {
            while receiver.recv_timeout(WATCH_SETTLE).is_ok() {}
            let start = {
                let mut map = lock();
                match map.get_mut(&key) {
                    Some(entry) => {
                        entry.dirty = true;
                        if entry.building {
                            false
                        } else {
                            entry.building = true;
                            entry.last_start = Some(Instant::now());
                            entry.progress = BuildProgress::default();
                            true
                        }
                    }
                    None => break,
                }
            };
            if start {
                spawn_build(key.clone(), root.clone());
            }
        }
    });
    Some(watcher)
}

fn spawn_build(key: String, root: PathBuf) {
    std::thread::spawn(move || {
        let progress_key = key.clone();
        let index = build_index_tracked(&root, |scanned| {
            let mut map = lock();
            if let Some(entry) = map.get_mut(&progress_key) {
                entry.progress.scanned_files = scanned;
            }
        });
        let mut map = lock();
        let Some(entry) = map.get_mut(&key) else {
            return;
        };
        entry.index = Some(index);
        if entry.dirty {
            entry.dirty = false;
            entry.building = true;
            entry.last_start = Some(Instant::now());
            entry.progress = BuildProgress::default();
            drop(map);
            spawn_build(key, root);
        } else {
            entry.building = false;
        }
    });
}

/// Searches indexed files by path and content.
pub fn search(projects: &[String], query: &str, limit: usize, timeout: Duration) -> SearchResult {
    let map = lock();
    let mut incomplete = false;
    let mut indexes: Vec<&ProjectIndex> = Vec::new();
    for project in projects {
        if is_ssh_directory(project) {
            continue;
        }
        match map.get(project) {
            Some(entry) => {
                if entry.building {
                    incomplete = true;
                }
                if let Some(index) = &entry.index {
                    if !index.complete {
                        incomplete = true;
                    }
                    indexes.push(index);
                } else {
                    incomplete = true;
                }
            }
            None => incomplete = true,
        }
    }
    indexes.sort_by_key(|index| index.files.len());
    let (hits, timed_out) = search_indexes(&indexes, query, limit, timeout);
    SearchResult {
        hits,
        incomplete: incomplete || timed_out,
    }
}

fn search_indexes(
    indexes: &[&ProjectIndex],
    query: &str,
    limit: usize,
    timeout: Duration,
) -> (Vec<SearchHit>, bool) {
    let needle = query.to_lowercase();
    let start = Instant::now();
    let mut hits = Vec::new();
    let mut timed_out = false;
    'outer: for index in indexes {
        for file in &index.files {
            if start.elapsed() > timeout {
                timed_out = true;
                break 'outer;
            }
            if hits.len() >= limit {
                break 'outer;
            }
            if file.display.to_lowercase().contains(&needle) {
                hits.push(SearchHit {
                    path: file.display.clone(),
                    line: None,
                    text: String::new(),
                });
                if hits.len() >= limit {
                    break 'outer;
                }
            }
            let Ok(bytes) = fs::read(&file.path) else {
                continue;
            };
            if bytes.contains(&0) {
                continue;
            }
            let Ok(text) = String::from_utf8(bytes) else {
                continue;
            };
            for (line_index, line) in text.lines().enumerate() {
                if line.to_lowercase().contains(&needle) {
                    hits.push(SearchHit {
                        path: file.display.clone(),
                        line: Some(line_index + 1),
                        text: line.trim().chars().take(200).collect(),
                    });
                    if hits.len() >= limit {
                        break 'outer;
                    }
                }
            }
        }
    }
    (hits, timed_out)
}

#[cfg(test)]
fn build_index(root: &Path) -> ProjectIndex {
    build_index_tracked(root, |_| {})
}

fn build_index_tracked(root: &Path, mut progress: impl FnMut(u32)) -> ProjectIndex {
    let start = Instant::now();
    let mut complete = true;
    let mut directories: Vec<(PathBuf, Vec<(PathBuf, u64)>)> = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    let mut scanned = 0_u32;
    let mut last_report = Instant::now();
    while let Some(dir) = stack.pop() {
        if start.elapsed() > BUILD_BUDGET {
            complete = false;
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut files = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || SKIPPED_DIRS.contains(&name.as_str()) {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                stack.push(entry.path());
            } else if file_type.is_file() {
                let size = entry.metadata().map_or(u64::MAX, |metadata| metadata.len());
                scanned = scanned.saturating_add(1);
                if size <= MAX_FILE_BYTES {
                    files.push((entry.path(), size));
                }
                if scanned.is_multiple_of(64) || last_report.elapsed() >= Duration::from_millis(100)
                {
                    progress(scanned);
                    last_report = Instant::now();
                }
            }
        }
        if !files.is_empty() {
            files.sort();
            directories.push((dir, files));
        }
    }
    progress(scanned);
    directories.sort_by_key(|(_, files)| files.len());
    let mut indexed = Vec::new();
    let mut bytes = 0_u64;
    'collect: for (_, files) in directories {
        for (path, size) in files {
            if indexed.len() >= MAX_FILES {
                complete = false;
                break 'collect;
            }
            let display = path.display().to_string();
            bytes = bytes.saturating_add(size);
            indexed.push(IndexedFile { path, display });
        }
    }
    ProjectIndex {
        files: indexed,
        complete,
        bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BuildProgress, Entry, IndexedFile, ProjectIndex, build_index, project_report, report_from,
        search_indexes,
    };
    use rin_core::ProjectIndexState;
    use std::collections::HashMap;
    use std::fs;
    use std::time::Duration;
    use tempfile::tempdir;

    #[test]
    fn indexes_small_directories_first_and_searches_content() {
        let root = tempdir().expect("temp dir");
        let big = root.path().join("big");
        let small = root.path().join("small");
        fs::create_dir_all(&big).expect("big dir");
        fs::create_dir_all(&small).expect("small dir");
        fs::write(big.join("one.txt"), "needle one\n").expect("writes");
        fs::write(big.join("two.txt"), "two\n").expect("writes");
        fs::write(small.join("three.txt"), "three\nneedle small\n").expect("writes");

        let index = build_index(root.path());
        assert!(index.complete);
        assert!(index.files[0].path.starts_with(&small));
        let (hits, timed_out) = search_indexes(&[&index], "needle", 10, Duration::from_secs(2));
        assert!(!timed_out);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].path, small.join("three.txt").display().to_string());
        assert_eq!(hits[0].line, Some(2));
    }

    #[test]
    fn reports_state_size_and_relative_paths() {
        let root = tempdir().expect("temp dir");
        let project = root.path().display().to_string();
        let path = root.path().join("src").join("main.rs");
        let index = ProjectIndex {
            files: vec![IndexedFile {
                path: path.clone(),
                display: path.display().to_string(),
            }],
            complete: true,
            bytes: 42,
        };
        let mut map = HashMap::new();
        map.insert(
            project.clone(),
            Entry {
                index: Some(index),
                building: false,
                dirty: false,
                last_start: None,
                watcher: None,
                progress: BuildProgress { scanned_files: 3 },
            },
        );
        let report = report_from(
            &map,
            &[project.clone(), "ssh://example/project".to_string()],
        );
        assert_eq!(report.projects.len(), 2);
        let first = &report.projects[0];
        assert_eq!(first.path, project);
        assert_eq!(first.state, ProjectIndexState::Ready);
        assert_eq!(first.scanned_files, 3);
        assert_eq!(first.indexed_files, 1);
        assert_eq!(first.indexed_bytes, 42);
        assert_eq!(first.files, vec!["src/main.rs".to_string()]);
        assert_eq!(report.projects[1].state, ProjectIndexState::Remote);
        assert_eq!(
            project_report(None, &project).state,
            ProjectIndexState::Missing
        );
    }

    #[test]
    fn skips_heavy_directories() {
        let root = tempdir().expect("temp dir");
        let heavy = root.path().join("node_modules");
        fs::create_dir_all(&heavy).expect("heavy dir");
        fs::write(heavy.join("dep.js"), "needle\n").expect("writes");
        let index = build_index(root.path());
        assert!(index.files.is_empty());
    }
}
