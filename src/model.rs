use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Likes,
    Bookmarks,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Likes => "likes",
            Self::Bookmarks => "bookmarks",
        }
    }

    pub fn required_scope(self) -> &'static str {
        match self {
            Self::Likes => "like.read",
            Self::Bookmarks => "bookmark.read",
        }
    }

    pub fn from_filename(name: &str) -> Option<Self> {
        let (stem, extension) = name.rsplit_once('.')?;
        if !matches!(extension, "json" | "jsonl" | "txt" | "js") {
            return None;
        }
        let stem = stem.to_ascii_lowercase();
        let prefix = stem.trim_start_matches("seed-");
        for (singular, kind) in [("bookmark", Self::Bookmarks), ("like", Self::Likes)] {
            if let Some(suffix) = prefix.strip_prefix(singular)
                && matches!(
                    suffix.trim_start_matches('s').chars().next(),
                    None | Some('-' | '_')
                )
            {
                return Some(kind);
            }
        }
        None
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct PostMetrics {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub likes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reposts: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replies: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quotes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bookmarks: Option<u64>,
}

impl PostMetrics {
    pub fn is_empty(&self) -> bool {
        self.likes.is_none()
            && self.reposts.is_none()
            && self.replies.is_none()
            && self.quotes.is_none()
            && self.bookmarks.is_none()
    }

    pub fn merge(&mut self, other: &Self) {
        if other.likes.is_some() {
            self.likes = other.likes;
        }
        if other.reposts.is_some() {
            self.reposts = other.reposts;
        }
        if other.replies.is_some() {
            self.replies = other.replies;
        }
        if other.quotes.is_some() {
            self.quotes = other.quotes;
        }
        if other.bookmarks.is_some() {
            self.bookmarks = other.bookmarks;
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Post {
    pub id: String,
    pub text: String,
    pub author_id: Option<String>,
    pub author: Option<String>,
    pub created_at: Option<String>,
    pub first_saved: Option<String>,
    pub article_title: Option<String>,
    pub links: BTreeSet<String>,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metrics: Option<PostMetrics>,
}

impl Post {
    pub fn merge(&mut self, other: Self) {
        if other.text.len() > self.text.len() {
            self.text = other.text;
        }
        if self.author.is_none() {
            self.author = other.author;
        }
        if self.author_id.is_none() {
            self.author_id = other.author_id;
        }
        if self.created_at.is_none() {
            self.created_at = other.created_at;
        }
        if self.first_saved.is_none()
            || other.first_saved.as_ref().is_some_and(|date| {
                self.first_saved
                    .as_ref()
                    .is_some_and(|current| date < current)
            })
        {
            self.first_saved = other.first_saved;
        }
        if self.article_title.is_none() {
            self.article_title = other.article_title;
        }
        self.links.extend(other.links);
        if let Some(other_metrics) = other.metrics {
            match &mut self.metrics {
                Some(current) => current.merge(&other_metrics),
                None if !other_metrics.is_empty() => self.metrics = Some(other_metrics),
                None => {}
            }
        }
        if let Some(author) = &self.author {
            self.url = format!("https://x.com/{author}/status/{}", self.id);
        } else if self.url.is_empty() {
            self.url = format!("https://x.com/i/status/{}", self.id);
        }
    }
}

pub type Posts = BTreeMap<String, Post>;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct KindSyncState {
    pub last_sync_at: Option<String>,
    pub last_day: Option<String>,
    pub newest_id: Option<String>,
    pub backfill_next_token: Option<String>,
    pub total_api_posts_read: u64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SyncState {
    pub likes: KindSyncState,
    pub bookmarks: KindSyncState,
}

impl SyncState {
    pub fn for_kind(&self, kind: Kind) -> &KindSyncState {
        match kind {
            Kind::Likes => &self.likes,
            Kind::Bookmarks => &self.bookmarks,
        }
    }

    pub fn for_kind_mut(&mut self, kind: Kind) -> &mut KindSyncState {
        match kind {
            Kind::Likes => &mut self.likes,
            Kind::Bookmarks => &mut self.bookmarks,
        }
    }
}

pub fn archive_path(root: &Path, kind: Kind) -> PathBuf {
    root.join(format!("x-{}-archive", kind.name()))
        .join("imported.json")
}

pub fn state_path(root: &Path) -> PathBuf {
    root.join("sync-state.json")
}

pub fn acquire_lock(root: &Path) -> Result<File> {
    fs::create_dir_all(root)?;
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("twitter-extractor.lock"))?;
    lock.lock()?;
    Ok(lock)
}

pub fn atomic_write_private(path: &Path, data: &[u8]) -> Result<bool> {
    match fs::read(path) {
        Ok(previous) if previous == data => return Ok(false),
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let dir = path.parent().ok_or("target path has no parent")?;
    fs::create_dir_all(dir)?;
    let mut temp = NamedTempFile::new_in(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    temp.write_all(data)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    if let Ok(dir_handle) = File::open(dir) {
        let _ = dir_handle.sync_all();
    }
    Ok(true)
}

pub fn write_archive(root: &Path, kind: Kind, posts: &Posts) -> Result<bool> {
    let data = serde_json::to_vec(&json!({ "posts": posts.values().collect::<Vec<_>>() }))?;
    atomic_write_private(&archive_path(root, kind), &data)
}

pub fn load_sync_state(root: &Path) -> Result<SyncState> {
    let path = state_path(root);
    if !path.try_exists()? {
        return Ok(SyncState::default());
    }
    let raw = fs::read_to_string(&path)?;
    Ok(serde_json::from_str(&raw)?)
}

pub fn save_sync_state(root: &Path, state: &SyncState) -> Result<()> {
    let mut data = serde_json::to_vec_pretty(state)?;
    data.push(b'\n');
    let _ = atomic_write_private(&state_path(root), &data)?;
    Ok(())
}

pub fn valid_handle(handle: &str) -> bool {
    (1..=15).contains(&handle.len())
        && handle
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub fn extract_iso_date(value: &str) -> Option<String> {
    let day = value.get(..10)?;
    let bytes = day.as_bytes();
    bytes
        .iter()
        .enumerate()
        .all(|(i, b)| {
            if i == 4 || i == 7 {
                *b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
        .then(|| day.to_owned())
}

pub fn str_field<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| value.get(key).and_then(Value::as_str))
        .filter(|s| !s.is_empty())
}

pub fn merge_post(posts: &mut Posts, post: Post) -> bool {
    match posts.entry(post.id.clone()) {
        std::collections::btree_map::Entry::Vacant(entry) => {
            entry.insert(post);
            true
        }
        std::collections::btree_map::Entry::Occupied(mut entry) => {
            entry.get_mut().merge(post);
            false
        }
    }
}
