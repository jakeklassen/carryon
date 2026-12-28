//! What the user has set up on this machine.

use std::{fs, io, io::Write, path::Path};

use serde::{Deserialize, Serialize};

use crate::host::{Connection, Host};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultPlace {
    pub host: Connection,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    pub hosts: Vec<Host>,
    pub vault: Option<VaultPlace>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            hosts: vec![Host::new(Connection::ThisMachine)],
            vault: None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("can't read or write Carryon's settings: {0}")]
    Io(#[from] io::Error),
    #[error("Carryon's settings file is damaged: {0}")]
    Damaged(#[from] serde_json::Error),
}

impl Config {
    /// Reads the settings. A missing file gives the defaults; a damaged one is
    /// an error, so it is never silently replaced.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        match fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let folder = path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(folder)?;
        let mut temp = tempfile::NamedTempFile::new_in(folder)?;
        temp.write_all(&serde_json::to_vec_pretty(self)?)?;
        temp.as_file().sync_all()?;
        temp.persist(path).map_err(|e| e.error)?;
        Ok(())
    }

    /// Adds a host, unless it is already there.
    pub fn add(&mut self, connection: Connection) -> bool {
        let new = !self.hosts.iter().any(|host| host.connection == connection);
        if new {
            self.hosts.push(Host::new(connection));
        }
        new
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_restart_and_damage_is_noticed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("carryon/settings.json");
        let mut config = Config::load(&path).unwrap();
        assert!(config.add(Connection::ssh("mini").unwrap()));
        assert!(!config.add(Connection::ssh("mini").unwrap()));
        config.vault = Some(VaultPlace {
            host: Connection::ssh("mini").unwrap(),
            path: "~/carryon-vault".into(),
        });
        config.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), config);

        fs::write(&path, "{").unwrap();
        assert!(matches!(Config::load(&path), Err(ConfigError::Damaged(_))));
    }
}
