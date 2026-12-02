use crate::model::Result;
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct AppConfig {
    pub data_dir: Option<PathBuf>,
    pub auth_file: Option<PathBuf>,
    pub time_zone: Option<String>,
    pub vault: Option<PathBuf>,
    pub import: ImportConfig,
    pub sync: SyncConfig,
    #[serde(default)]
    pub sinks: Vec<SinkConfig>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct ImportConfig {
    pub sources: Vec<SourceEntry>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SourceEntry {
    pub path: PathBuf,
    pub kind: Option<crate::model::Kind>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct SyncConfig {
    pub initial_page_size: usize,
    pub max_posts: usize,
    pub max_pages: usize,
    pub stop_after_known: usize,
    pub write_daily_snapshot: bool,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            initial_page_size: 10,
            max_posts: 100,
            max_pages: 10,
            stop_after_known: 2,
            write_daily_snapshot: true,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum SinkConfig {
    Jsonl {
        path: PathBuf,
        #[serde(default)]
        kinds: Vec<crate::model::Kind>,
    },
    Markdown {
        dir: PathBuf,
        #[serde(default)]
        kinds: Vec<crate::model::Kind>,
        #[serde(default)]
        tag: Option<String>,
    },
    Exec {
        command: Vec<String>,
        #[serde(default)]
        kinds: Vec<crate::model::Kind>,
    },
}

pub fn home_dir() -> Result<PathBuf> {
    env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| "HOME environment variable is unset".into())
}

pub fn expand_tilde(path: &Path) -> Result<PathBuf> {
    let text = path.to_string_lossy();
    if text == "~" {
        return home_dir();
    }
    if let Some(rest) = text.strip_prefix("~/") {
        return Ok(home_dir()?.join(rest));
    }
    Ok(path.to_path_buf())
}

pub fn default_config_path() -> Result<PathBuf> {
    let base = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or(home_dir()?.join(".config"));
    Ok(base.join("twitter-extractor").join("config.toml"))
}

pub fn default_data_dir() -> Result<PathBuf> {
    let base = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or(home_dir()?.join(".local/share"));
    Ok(base.join("twitter-extractor"))
}

pub fn default_auth_file() -> Result<PathBuf> {
    let base = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or(home_dir()?.join(".config"));
    Ok(base.join("twitter-extractor").join("x-oauth.json"))
}

pub fn default_state_dir() -> Result<PathBuf> {
    let base = env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or(home_dir()?.join(".local/state"));
    Ok(base.join("twitter-extractor"))
}

pub fn load_config(explicit: Option<&Path>) -> Result<AppConfig> {
    let path = match explicit {
        Some(path) => expand_tilde(path)?,
        None => default_config_path()?,
    };
    if !path.try_exists()? {
        if explicit.is_some() {
            return Err(format!("config file not found: {}", path.display()).into());
        }
        return Ok(AppConfig::default());
    }
    let raw = fs::read_to_string(&path)?;
    let cfg: AppConfig = toml::from_str(&raw)?;
    Ok(cfg)
}
