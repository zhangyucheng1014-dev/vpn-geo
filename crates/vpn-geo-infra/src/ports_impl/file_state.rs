use std::{
    fs, io,
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    path::PathBuf,
    sync::Mutex,
};

use async_trait::async_trait;
use vpn_geo_app::{AppError, AppResult, ports::StateStore};
use vpn_geo_domain::model::DaemonState;

use super::{backup::atomic_write, layout::SystemLayout};

pub struct FileStateStore {
    layout: SystemLayout,
    lock: Mutex<Option<fs::File>>,
    daemon_lock: Mutex<Option<fs::File>>,
}

impl FileStateStore {
    pub fn new(layout: SystemLayout) -> Self {
        Self {
            layout,
            lock: Mutex::new(None),
            daemon_lock: Mutex::new(None),
        }
    }

    fn state_path(&self) -> PathBuf {
        self.layout.state_dir().join("state.json")
    }

    fn lock_path(&self) -> PathBuf {
        self.layout.state_dir().join("run.lock")
    }

    fn daemon_lock_path(&self) -> PathBuf {
        self.layout.state_dir().join("daemon.lock")
    }

    fn acquire(&self, path: &PathBuf) -> AppResult<bool> {
        fs::create_dir_all(self.layout.state_dir()).map_err(|error| {
            AppError::state(format!(
                "create state directory {}: {error}",
                self.layout.state_dir().display()
            ))
        })?;
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(path)
            .map_err(|error| AppError::state(format!("open lock: {error}")))?;
        let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if result != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::EWOULDBLOCK) {
                return Ok(false);
            }
            return Err(AppError::state(format!("lock state: {error}")));
        }
        *self.lock.lock().unwrap() = Some(file);
        Ok(true)
    }
}

#[async_trait]
impl StateStore for FileStateStore {
    async fn load(&self) -> AppResult<DaemonState> {
        let path = self.state_path();
        match fs::read(&path) {
            Ok(bytes) => {
                let state: DaemonState = serde_json::from_slice(&bytes).map_err(|error| {
                    AppError::state(format!("decode {}: {error}", path.display()))
                })?;
                if state.schema_version > 1 {
                    return Err(AppError::state(format!(
                        "unsupported state schema version {}",
                        state.schema_version
                    )));
                }
                Ok(state)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(DaemonState::default()),
            Err(error) => Err(AppError::state(format!("read {}: {error}", path.display()))),
        }
    }

    async fn save(&self, state: &DaemonState) -> AppResult<()> {
        let bytes = serde_json::to_vec_pretty(state)
            .map_err(|error| AppError::state(format!("encode state: {error}")))?;
        atomic_write(&self.state_path(), &bytes, 0o600)
    }

    async fn lock(&self) -> AppResult<bool> {
        self.acquire(&self.lock_path())
    }

    async fn unlock(&self) {
        if let Some(file) = self.lock.lock().unwrap().take() {
            unsafe {
                libc::flock(file.as_raw_fd(), libc::LOCK_UN);
            }
        }
    }

    async fn lock_daemon(&self) -> AppResult<bool> {
        fs::create_dir_all(self.layout.state_dir()).map_err(|error| {
            AppError::state(format!(
                "create state directory {}: {error}",
                self.layout.state_dir().display()
            ))
        })?;
        let path = self.daemon_lock_path();
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .map_err(|error| AppError::state(format!("open daemon lock: {error}")))?;
        let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if result != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::EWOULDBLOCK) {
                return Ok(false);
            }
            return Err(AppError::state(format!("lock daemon: {error}")));
        }
        *self.daemon_lock.lock().unwrap() = Some(file);
        Ok(true)
    }

    async fn unlock_daemon(&self) {
        if let Some(file) = self.daemon_lock.lock().unwrap().take() {
            unsafe {
                libc::flock(file.as_raw_fd(), libc::LOCK_UN);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn state_round_trips_and_lock_is_exclusive() {
        let temp = tempfile::tempdir().unwrap();
        let layout = SystemLayout::new(temp.path(), temp.path().join("home"));
        let store = FileStateStore::new(layout.clone());
        let state = DaemonState {
            last_benchmark_at: Some(42),
            ..DaemonState::default()
        };
        store.save(&state).await.unwrap();
        assert_eq!(store.load().await.unwrap().last_benchmark_at, Some(42));

        let other = FileStateStore::new(layout);
        assert!(store.lock().await.unwrap());
        assert!(!other.lock().await.unwrap());
        store.unlock().await;
        assert!(other.lock().await.unwrap());
        other.unlock().await;

        assert!(store.lock_daemon().await.unwrap());
        assert!(!other.lock_daemon().await.unwrap());
        store.unlock_daemon().await;
        assert!(other.lock_daemon().await.unwrap());
        other.unlock_daemon().await;
    }
}
