use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use vpn_geo_app::{AppError, AppResult};

use super::layout::{Scope, SystemLayout};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ManifestEntry {
    existed: bool,
    backup: Option<String>,
    mode: Option<u32>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Manifest {
    #[serde(default)]
    entries: BTreeMap<String, ManifestEntry>,
}

#[derive(Clone, Debug)]
pub struct FileManager {
    manifest_path: PathBuf,
    backup_dir: PathBuf,
    manifest: Manifest,
}

impl FileManager {
    pub fn load(layout: &SystemLayout, scope: Scope) -> AppResult<Self> {
        let (manifest_path, backup_dir) = match scope {
            Scope::System => (
                layout.system_state_dir().join("manifest.json"),
                layout.system_state_dir().join("backups"),
            ),
            Scope::User => (
                layout.state_dir().join("manifest.json"),
                layout.state_dir().join("backups"),
            ),
        };
        let manifest = match fs::read(&manifest_path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| {
                AppError::state(format!(
                    "decode manifest {}: {error}",
                    manifest_path.display()
                ))
            })?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Manifest::default(),
            Err(error) => {
                return Err(AppError::state(format!(
                    "read manifest {}: {error}",
                    manifest_path.display()
                )));
            }
        };
        Ok(Self {
            manifest_path,
            backup_dir,
            manifest,
        })
    }

    pub fn is_managed(&self, target: &Path) -> bool {
        self.manifest.entries.contains_key(&path_key(target))
    }

    pub fn write(&mut self, target: &Path, contents: &[u8], mode: Option<u32>) -> AppResult<bool> {
        let existing = fs::read(target).ok();
        let existing_mode = fs::metadata(target)
            .ok()
            .map(|metadata| metadata.permissions().mode() & 0o7777);
        if existing.as_deref() == Some(contents)
            && mode.is_none_or(|wanted| existing_mode == Some(wanted))
        {
            return Ok(false);
        }
        self.ensure_backup(target)?;
        let mode = mode.or(existing_mode).unwrap_or(0o644);
        atomic_write(target, contents, mode)?;
        self.save_manifest()?;
        Ok(true)
    }

    pub fn restore_all(&mut self) -> AppResult<Vec<PathBuf>> {
        let entries: Vec<_> = self
            .manifest
            .entries
            .iter()
            .map(|(path, entry)| (PathBuf::from(path), entry.clone()))
            .collect();
        let mut restored = Vec::new();
        for (target, entry) in entries {
            if entry.existed {
                if let Some(backup) = &entry.backup {
                    let bytes = fs::read(backup).map_err(|error| {
                        AppError::state(format!("read backup {backup}: {error}"))
                    })?;
                    atomic_write(&target, &bytes, entry.mode.unwrap_or(0o644))?;
                    restored.push(target);
                }
            } else if target.exists() {
                fs::remove_file(&target).map_err(|error| {
                    AppError::state(format!("remove {}: {error}", target.display()))
                })?;
                restored.push(target);
            }
        }
        self.manifest.entries.clear();
        self.save_manifest()?;
        Ok(restored)
    }

    fn ensure_backup(&mut self, target: &Path) -> AppResult<()> {
        let key = path_key(target);
        if self.manifest.entries.contains_key(&key) {
            return Ok(());
        }
        let entry = if target.exists() {
            let bytes = fs::read(target)
                .map_err(|error| AppError::state(format!("read {}: {error}", target.display())))?;
            let metadata = fs::metadata(target)
                .map_err(|error| AppError::state(format!("stat {}: {error}", target.display())))?;
            let digest = hex_digest(key.as_bytes());
            fs::create_dir_all(&self.backup_dir).map_err(|error| {
                AppError::state(format!(
                    "create backup directory {}: {error}",
                    self.backup_dir.display()
                ))
            })?;
            let backup = self.backup_dir.join(format!("{digest}.bak"));
            atomic_write(&backup, &bytes, metadata.permissions().mode() & 0o7777)?;
            ManifestEntry {
                existed: true,
                backup: Some(backup.to_string_lossy().into_owned()),
                mode: Some(metadata.permissions().mode() & 0o7777),
            }
        } else {
            ManifestEntry {
                existed: false,
                backup: None,
                mode: None,
            }
        };
        self.manifest.entries.insert(key, entry);
        self.save_manifest()
    }

    fn save_manifest(&self) -> AppResult<()> {
        let bytes = serde_json::to_vec_pretty(&self.manifest)
            .map_err(|error| AppError::state(format!("encode manifest: {error}")))?;
        atomic_write(&self.manifest_path, &bytes, 0o600)
    }
}

pub fn path_key(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

pub fn atomic_write(target: &Path, contents: &[u8], mode: u32) -> AppResult<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| AppError::io(format!("create {}: {error}", parent.display())))?;
    }
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let name = target
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("file");
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temp = parent.join(format!(
        ".{name}.vpn-geo-{}-{counter}-{nonce}.tmp",
        std::process::id()
    ));
    let result = (|| -> AppResult<()> {
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(mode)
            .open(&temp)
            .map_err(|error| AppError::io(format!("create {}: {error}", temp.display())))?;
        file.write_all(contents)
            .map_err(|error| AppError::io(format!("write {}: {error}", temp.display())))?;
        file.sync_all()
            .map_err(|error| AppError::io(format!("sync {}: {error}", temp.display())))?;
        fs::set_permissions(&temp, fs::Permissions::from_mode(mode))
            .map_err(|error| AppError::io(format!("chmod {}: {error}", temp.display())))?;
        drop(file);
        fs::rename(&temp, target)
            .map_err(|error| AppError::io(format!("replace {}: {error}", target.display())))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn hex_digest(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_update_and_restore_preserve_original_and_remove_created() {
        let temp = tempfile::tempdir().unwrap();
        let layout = SystemLayout::new(temp.path(), temp.path().join("home"));
        let original = layout.path("/etc/test.conf");
        atomic_write(&original, b"original", 0o640).unwrap();
        let created = layout.path("/etc/created.conf");

        let mut manager = FileManager::load(&layout, Scope::System).unwrap();
        assert!(manager.write(&original, b"updated", None).unwrap());
        assert!(manager.write(&created, b"new", Some(0o644)).unwrap());
        assert_eq!(fs::read(&original).unwrap(), b"updated");
        assert_eq!(fs::read(&created).unwrap(), b"new");

        let mut restorer = FileManager::load(&layout, Scope::System).unwrap();
        let restored = restorer.restore_all().unwrap();
        assert_eq!(restored.len(), 2);
        assert_eq!(fs::read(&original).unwrap(), b"original");
        assert!(!created.exists());
    }
}
