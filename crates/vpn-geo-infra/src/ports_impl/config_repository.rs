use std::path::{Path, PathBuf};

use vpn_geo_app::{AppError, AppResult};
use vpn_geo_domain::config::Config;

use super::layout::SystemLayout;

pub fn system_config_path(layout: &SystemLayout) -> PathBuf {
    layout.path("/etc/vpn-geo/config.toml")
}

pub fn user_config_path(layout: &SystemLayout) -> PathBuf {
    layout.home_path(".config/vpn-geo/config.toml")
}

pub async fn load_config(
    layout: &SystemLayout,
    explicit: Option<&Path>,
) -> AppResult<(Config, PathBuf)> {
    if let Some(path) = explicit {
        let text = read_required(path).await?;
        let config = Config::parse(&text)?;
        return Ok((config, path.to_path_buf()));
    }
    let system = system_config_path(layout);
    let user = user_config_path(layout);
    let system_text = read_optional(&system).await?;
    let user_text = read_optional(&user).await?;
    let config = Config::parse_overlay(system_text.as_deref(), user_text.as_deref())?;
    let path = if user_text.is_some() {
        user
    } else if system_text.is_some() {
        system
    } else {
        user
    };
    Ok((config, path))
}

async fn read_optional(path: &Path) -> AppResult<Option<String>> {
    match tokio::fs::read_to_string(path).await {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(AppError::io(format!("read {}: {error}", path.display()))),
    }
}

async fn read_required(path: &Path) -> AppResult<String> {
    tokio::fs::read_to_string(path)
        .await
        .map_err(|error| AppError::io(format!("read {}: {error}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn missing_config_uses_defaults_and_user_overrides_system() {
        let temp = tempfile::tempdir().unwrap();
        let layout = SystemLayout::new(temp.path(), temp.path().join("home"));
        let (config, path) = load_config(&layout, None).await.unwrap();
        assert_eq!(config.version, 5);
        assert_eq!(path, user_config_path(&layout));

        std::fs::create_dir_all(system_config_path(&layout).parent().unwrap()).unwrap();
        std::fs::write(system_config_path(&layout), "poll_interval = \"40s\"").unwrap();
        std::fs::create_dir_all(user_config_path(&layout).parent().unwrap()).unwrap();
        std::fs::write(user_config_path(&layout), "poll_interval = \"15s\"").unwrap();
        let (config, _) = load_config(&layout, None).await.unwrap();
        assert_eq!(config.poll_interval, std::time::Duration::from_secs(15));
    }
}
