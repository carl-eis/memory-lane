//! The projects memories belong to, and which one a folder is in.
//!
//! A project is a folder: the main folder of a git repository, shared by all its worktrees,
//! or any folder outside one. Memories that belong to no project are kept in the built-in
//! project [`GLOBAL`], which every project's searches see too.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use rusqlite::{OptionalExtension, Row, params};

use crate::db::{Db, error};
use crate::git;
use crate::memory::{Settings, now};

/// The project of what is true everywhere: preferences, habits, facts about the user's setup.
pub const GLOBAL: i64 = 1;

#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    pub id: i64,
    pub name: String,
    /// The folder. `None` for [`GLOBAL`].
    pub root: Option<PathBuf>,
    pub created: i64,
}

impl Project {
    pub fn is_global(&self) -> bool {
        self.id == GLOBAL
    }
}

/// `path` as the system names it, without the `\\?\` Windows puts before it.
pub fn real(path: &Path) -> PathBuf {
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path,
    }
}

fn home() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(|home| real(Path::new(&home)))
}

fn row(row: &Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: row.get(0)?,
        name: row.get(1)?,
        root: row.get::<_, Option<String>>(2)?.map(PathBuf::from),
        created: row.get(3)?,
    })
}

/// The folder that stands for the project `folder` is in, and whether it is a repository.
fn folder_of(folder: &Path) -> (PathBuf, bool) {
    git::repository(folder).map_or_else(|| (real(folder), false), |dir| (real(&dir), true))
}

impl Db {
    /// Every project by name, [`GLOBAL`] first.
    pub fn projects(&self) -> io::Result<Vec<Project>> {
        let mut statement = self
            .conn()
            .prepare(
                "SELECT id, name, root, created FROM projects
                 ORDER BY id <> 1, name COLLATE NOCASE, id",
            )
            .map_err(error)?;
        let rows = statement.query_map([], row).map_err(error)?;
        rows.collect::<Result<_, _>>().map_err(error)
    }

    pub fn project(&self, id: i64) -> io::Result<Option<Project>> {
        self.conn()
            .query_row(
                "SELECT id, name, root, created FROM projects WHERE id = ?1",
                [id],
                row,
            )
            .optional()
            .map_err(error)
    }

    fn project_at(&self, root: &Path) -> io::Result<Option<Project>> {
        self.conn()
            .query_row(
                "SELECT id, name, root, created FROM projects WHERE root = ?1",
                [root.to_string_lossy()],
                row,
            )
            .optional()
            .map_err(error)
    }

    /// The project `folder` is in, when there is one: its repository, or the nearest folder
    /// above it that was added.
    pub fn find_project(&self, folder: &Path) -> io::Result<Option<Project>> {
        let (root, _) = folder_of(folder);
        for dir in root.ancestors() {
            if let Some(project) = self.project_at(dir)? {
                return Ok(Some(project));
            }
        }
        Ok(None)
    }

    /// The project `folder` is in, made when there is none yet. The home folder and the root
    /// of a drive are refused: an agent started there is in no project.
    pub fn ensure_project(&self, folder: &Path) -> io::Result<Project> {
        if let Some(project) = self.find_project(folder)? {
            return Ok(project);
        }
        let (root, repository) = folder_of(folder);
        if !repository && (root.parent().is_none() || home().is_some_and(|home| home == root)) {
            return Err(io::Error::other(format!(
                "{} is not a project; keep this in the global scope, or work in a project's folder",
                root.display()
            )));
        }
        self.insert_project(&root, repository)
    }

    /// Add `folder` as a project, or find the one it is already. Its documents are read,
    /// also outside a repository: the user chose it.
    pub fn add_project(&self, folder: &Path) -> io::Result<Project> {
        if !folder.is_dir() {
            return Err(io::Error::other(format!(
                "{} is not a folder",
                folder.display()
            )));
        }
        let (root, _) = folder_of(folder);
        match self.project_at(&root)? {
            Some(project) => Ok(project),
            None => self.insert_project(&root, true),
        }
    }

    fn insert_project(&self, root: &Path, documents: bool) -> io::Result<Project> {
        let name = root.file_name().map_or_else(
            || root.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let settings = Settings {
            documents,
            ..Settings::default()
        };
        // Another process may add the same folder at the same moment.
        self.conn()
            .execute(
                "INSERT INTO projects (name, root, created, settings) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (root) DO NOTHING",
                params![
                    name,
                    root.to_string_lossy(),
                    now(),
                    serde_json::to_string(&settings).map_err(io::Error::other)?
                ],
            )
            .map_err(error)?;
        self.project_at(root)?
            .ok_or_else(|| io::Error::other("the project could not be added"))
    }

    pub fn rename_project(&self, id: i64, name: &str) -> io::Result<()> {
        let name = name.trim();
        if name.is_empty() || id == GLOBAL {
            return Err(io::Error::other("a project needs a name"));
        }
        self.conn()
            .execute(
                "UPDATE projects SET name = ?2 WHERE id = ?1",
                params![id, name],
            )
            .map(|_| ())
            .map_err(error)
    }

    /// Remove a project with everything remembered about it. Its folder is not touched.
    pub fn remove_project(&self, id: i64) -> io::Result<()> {
        if id == GLOBAL {
            return Err(io::Error::other("the global memories cannot be removed"));
        }
        let tasks = self.tasks(Some(id))?;
        let chats = self.chats_of(id)?;
        self.conn()
            .execute("DELETE FROM projects WHERE id = ?1", [id])
            .map_err(error)?;
        for task in tasks {
            self.drop_images(task.id);
        }
        for chat in chats {
            let _ = std::fs::remove_dir_all(self.chat_folder(chat));
        }
        Ok(())
    }

    /// How many current memories each project has.
    pub fn memory_counts(&self) -> io::Result<HashMap<i64, usize>> {
        let mut statement = self
            .conn()
            .prepare(
                "SELECT project, count(*) FROM mem_records WHERE state = 'current' GROUP BY project",
            )
            .map_err(error)?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    usize::try_from(row.get::<_, i64>(1)?).unwrap_or(0),
                ))
            })
            .map_err(error)?;
        rows.collect::<Result<_, _>>().map_err(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{db, scratch};

    #[test]
    fn a_folder_is_one_project_and_so_are_the_folders_in_it() {
        let root = scratch("projects");
        std::fs::create_dir_all(root.join("src/deep")).unwrap();
        let store = Db::open(&db(&root)).unwrap();
        assert_eq!(store.projects().unwrap().len(), 1, "the global one");
        assert!(store.find_project(&root).unwrap().is_none());
        let project = store.ensure_project(&root).unwrap();
        assert_eq!(project.root.as_deref(), Some(root.as_path()));
        assert_eq!(
            store.ensure_project(&root.join("src/deep")).unwrap(),
            project
        );
        assert_eq!(store.add_project(&root).unwrap(), project);
        store.rename_project(project.id, "  Renamed ").unwrap();
        assert_eq!(store.projects().unwrap()[1].name, "Renamed");
        assert!(store.rename_project(project.id, " ").is_err());
        assert!(store.remove_project(GLOBAL).is_err());
        store.remove_project(project.id).unwrap();
        assert_eq!(store.projects().unwrap().len(), 1);
    }

    #[test]
    fn the_home_folder_is_not_a_project_by_accident() {
        let root = scratch("projects-home");
        let store = Db::open(&db(&root)).unwrap();
        // Unless the home folder itself is a repository, which some keep their dotfiles in.
        if let Some(home) = home().filter(|h| git::repository(h).is_none()) {
            assert!(store.ensure_project(&home).is_err());
        }
    }
}
