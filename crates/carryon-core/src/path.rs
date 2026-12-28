//! Which folder is the same project on another host.
//!
//! Hosts can run a different OS from the app, so their paths are strings
//! handled by [`PathStyle`], never `std::path::Path`.

use std::fmt::{self, Write as _};

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// The longest folder name Claude uses before it shortens it with a hash.
const MAX_FOLDER_LEN: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PathStyle {
    Posix,
    Windows,
}

impl PathStyle {
    /// This machine's.
    pub const HERE: Self = if cfg!(windows) {
        Self::Windows
    } else {
        Self::Posix
    };

    fn split(self, path: &str) -> Vec<&str> {
        path.split(|c| c == '/' || (self == Self::Windows && c == '\\'))
            .filter(|part| !part.is_empty())
            .collect()
    }

    fn same(self, a: &str, b: &str) -> bool {
        match self {
            Self::Posix => a == b,
            Self::Windows => a.to_lowercase() == b.to_lowercase(),
        }
    }
}

/// A project, named the same way on every host: a root and a path under it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "RawKey")]
pub struct ProjectKey {
    root: String,
    /// Separated by `/`. Empty for the root folder itself.
    path: String,
}

#[derive(Deserialize)]
struct RawKey {
    root: String,
    path: String,
}

impl TryFrom<RawKey> for ProjectKey {
    type Error = Error;

    fn try_from(raw: RawKey) -> Result<Self> {
        Self::new(&raw.root, &raw.path)
    }
}

impl ProjectKey {
    pub fn new(root: &str, path: &str) -> Result<Self> {
        let good = |part: &str| {
            !part.is_empty() && part != "." && part != ".." && !part.contains(['/', '\\', '\0'])
        };
        if !good(root) || !(path.is_empty() || path.split('/').all(good)) {
            return Err(Error::Invalid {
                what: "project",
                value: format!("{root}/{path}"),
            });
        }
        Ok(Self {
            root: root.into(),
            path: path.into(),
        })
    }

    pub fn root(&self) -> &str {
        &self.root
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    /// Where the vault keeps this project. The path becomes one folder name,
    /// so a project can't collide with folders inside its parent project.
    pub(crate) fn vault_prefix(&self) -> String {
        let path = if self.path.is_empty() {
            "."
        } else {
            &self.path
        };
        format!("projects/{}/{}", encode(&self.root), encode(path))
    }

    /// Reads the folder names in [`Self::vault_prefix`] back.
    pub(crate) fn from_vault(root: &str, path: &str) -> Option<Self> {
        let path = decode(path)?;
        let path = if path == "." { "" } else { &path };
        Self::new(&decode(root)?, path).ok()
    }
}

impl fmt::Display for ProjectKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.path.as_str() {
            "" => f.write_str(&self.root),
            path => write!(f, "{}/{path}", self.root),
        }
    }
}

/// Percent-encodes what isn't safe in a file name on every OS.
fn encode(name: &str) -> String {
    let last = name.len() - 1;
    let mut out = String::new();
    for (i, byte) in name.bytes().enumerate() {
        let edge_dot = byte == b'.' && (i == 0 || i == last);
        if (byte.is_ascii_alphanumeric() || b"-_.".contains(&byte)) && !edge_dot {
            out.push(byte.into());
        } else {
            // Writing to a string can't fail.
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

fn decode(name: &str) -> Option<String> {
    let mut bytes = Vec::new();
    let mut rest = name.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        if byte == b'%' {
            let hex = std::str::from_utf8(after.get(..2)?).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            rest = &after[2..];
        } else {
            bytes.push(byte);
            rest = after;
        }
    }
    String::from_utf8(bytes).ok()
}

/// One host's named folders, such as `code` at `/home/you/code`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Roots {
    pub style: PathStyle,
    /// Name and absolute path.
    pub roots: Vec<(String, String)>,
}

impl Roots {
    /// The project at `path`, or `None` when it is outside every root. The
    /// deepest root wins when one is inside another.
    pub fn project_at(&self, path: &str) -> Option<ProjectKey> {
        let parts = self.style.split(path);
        self.roots
            .iter()
            .filter_map(|(name, root)| {
                let root = self.style.split(root);
                let inside = parts.len() >= root.len()
                    && root.iter().zip(&parts).all(|(a, b)| self.style.same(a, b));
                inside.then_some((name, root.len()))
            })
            .max_by_key(|(_, depth)| *depth)
            .and_then(|(name, depth)| ProjectKey::new(name, &parts[depth..].join("/")).ok())
    }

    /// Where `project` is on this host, or `None` when it lacks the root.
    pub fn path_of(&self, project: &ProjectKey) -> Option<String> {
        let (_, root) = self.roots.iter().find(|(name, _)| *name == project.root)?;
        if project.path.is_empty() {
            return Some(root.clone());
        }
        Some(match self.style {
            PathStyle::Posix => format!("{}/{}", root.trim_end_matches('/'), project.path),
            PathStyle::Windows => format!(
                "{}\\{}",
                root.trim_end_matches(['/', '\\']),
                project.path.replace('/', "\\")
            ),
        })
    }
}

/// The folder in `~/.claude/projects` where Claude keeps the sessions of
/// `path`.
///
/// Claude shortens names over 200 characters with a hash it doesn't document,
/// so those are refused rather than guessed.
pub fn claude_folder(path: &str) -> Result<String> {
    let name: String = path
        .encode_utf16()
        .map(|unit| match u8::try_from(unit) {
            Ok(byte) if byte.is_ascii_alphanumeric() => byte.into(),
            _ => '-',
        })
        .collect();
    if name.len() > MAX_FOLDER_LEN {
        return Err(Error::Invalid {
            what: "project path (too long)",
            value: path.into(),
        });
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roots(style: PathStyle, code: &str) -> Roots {
        Roots {
            style,
            roots: vec![("code".into(), code.into())],
        }
    }

    #[test]
    fn one_project_has_a_path_on_every_host() {
        let wsl = roots(PathStyle::Posix, "/home/you/code");
        let mac = roots(PathStyle::Posix, "/Users/you/code/");
        let windows = roots(PathStyle::Windows, r"D:\code");

        let key = wsl.project_at("/home/you/code/games/chess").unwrap();
        assert_eq!(key.to_string(), "code/games/chess");
        assert_eq!(mac.path_of(&key).unwrap(), "/Users/you/code/games/chess");
        assert_eq!(windows.path_of(&key).unwrap(), r"D:\code\games\chess");
        assert_eq!(windows.project_at(r"d:\Code\games\chess"), Some(key));
    }

    #[test]
    fn a_similar_name_is_not_inside_the_root() {
        let wsl = roots(PathStyle::Posix, "/home/you/code");
        assert_eq!(wsl.project_at("/home/you/code-old/app"), None);
        assert_eq!(wsl.project_at("/home/you/Code/app"), None);
        assert_eq!(wsl.project_at("/home/you/code/../secret"), None);
    }

    #[test]
    fn the_deepest_root_wins() {
        let mut wsl = roots(PathStyle::Posix, "/home/you/code");
        wsl.roots.insert(0, ("home".into(), "/home/you".into()));
        assert_eq!(
            wsl.project_at("/home/you/code/app").unwrap().to_string(),
            "code/app"
        );
        assert_eq!(wsl.project_at("/home/you").unwrap().to_string(), "home");
    }

    #[test]
    fn folder_names_match_claudes() {
        // Seen on real hosts.
        for (path, folder) in [
            (r"D:\code", "D--code"),
            ("/home/you/code/my-shop", "-home-you-code-my-shop"),
            (
                "/home/you/code/app/.claude/worktrees/x",
                "-home-you-code-app--claude-worktrees-x",
            ),
        ] {
            assert_eq!(claude_folder(path).unwrap(), folder);
        }
        assert!(claude_folder(&"a".repeat(201)).is_err());
    }

    #[test]
    fn keys_cannot_escape_their_root() {
        for path in ["..", "a/../b", "/a", "a//b", r"a\b", "a/"] {
            assert!(ProjectKey::new("code", path).is_err(), "{path}");
        }
        let json = r#"{"root":"code","path":"../x"}"#;
        assert!(serde_json::from_str::<ProjectKey>(json).is_err());
    }

    #[test]
    fn vault_folders_are_distinct_and_safe() {
        let prefix = |path| ProjectKey::new("code", path).unwrap().vault_prefix();
        assert_eq!(prefix("a-b"), "projects/code/a-b");
        assert_eq!(prefix("a/b"), "projects/code/a%2Fb");
        assert_eq!(prefix(""), "projects/code/%2E");
        assert_eq!(prefix("50%"), "projects/code/50%25");
        for path in ["a-b", "a/b", "", "50%", "é"] {
            let key = ProjectKey::new("code", path).unwrap();
            let prefix = key.vault_prefix();
            let (root, name) = prefix["projects/".len()..].split_once('/').unwrap();
            assert_eq!(ProjectKey::from_vault(root, name), Some(key));
        }
        assert_eq!(ProjectKey::from_vault("code", "%2E%2E"), None);
        assert_eq!(ProjectKey::from_vault("code", "a%2"), None);
    }
}
