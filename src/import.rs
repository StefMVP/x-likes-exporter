use crate::model::{
    Kind, Post, PostMetrics, Posts, Result, archive_path, extract_iso_date, merge_post, str_field,
    valid_handle,
};
use regex::Regex;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    sync::LazyLock,
};

pub static STATUS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)https?://(?:www\.|mobile\.)?(?:x\.com|twitter\.com)/(?:i/web|[a-z0-9_]+)/status(?:es)?/([0-9]+)")
        .expect("valid status regex")
});

pub fn collect_files(path: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_dir() => {
            for entry in fs::read_dir(path)? {
                collect_files(&entry?.path(), out)?;
            }
        }
        Ok(meta) if meta.is_file() => out.push(path.to_path_buf()),
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    Ok(())
}

pub fn load_archive(root: &Path, kind: Kind) -> Result<Posts> {
    let mut posts = Posts::new();
    let path = archive_path(root, kind);
    if path.try_exists()? {
        read_export(&path, &mut posts)?;
    }
    Ok(posts)
}

pub fn parse_x_post_row(
    row: &Value,
    users: &BTreeMap<&str, &str>,
    fallback_saved: Option<&str>,
) -> Result<Post> {
    let row = row
        .get("like")
        .or_else(|| row.get("bookmark"))
        .unwrap_or(row);
    let url = str_field(row, &["url", "expandedUrl", "tweetUrl"]);
    let Some(id) = str_field(row, &["id", "tweetId", "tweet_id", "postId"])
        .or_else(|| {
            url.and_then(|u| STATUS_RE.captures(u))
                .and_then(|cap| cap.get(1))
                .map(|m| m.as_str())
        })
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
    else {
        return Err("post has no valid X ID".into());
    };

    let author_id = str_field(row, &["authorId", "author_id"]);
    let author = str_field(row, &["author", "username"])
        .or_else(|| author_id.and_then(|aid| users.get(aid).copied()))
        .or_else(|| {
            url.and_then(|u| u.split('/').nth(3))
                .filter(|handle| *handle != "i")
        })
        .filter(|handle| valid_handle(handle));

    let links: BTreeSet<String> = row
        .get("links")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .chain(
            row.pointer("/entities/urls")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|u| str_field(u, &["expanded_url", "unwound_url"])),
        )
        .map(str::to_owned)
        .collect();

    let metrics = extract_metrics(row);

    Ok(Post {
        id: id.into(),
        text: row
            .pointer("/note_tweet/text")
            .and_then(Value::as_str)
            .or_else(|| str_field(row, &["text", "fullText"]))
            .unwrap_or_default()
            .into(),
        author_id: author_id.map(str::to_owned),
        author: author.map(str::to_owned),
        created_at: str_field(row, &["createdAt", "created_at"]).map(str::to_owned),
        first_saved: str_field(row, &["firstSaved"])
            .and_then(extract_iso_date)
            .or_else(|| fallback_saved.map(str::to_owned)),
        article_title: row
            .pointer("/article/title")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| str_field(row, &["articleTitle", "article_title"]))
            .map(str::to_owned),
        links,
        url: format!("https://x.com/{}/status/{id}", author.unwrap_or("i")),
        metrics,
    })
}

fn extract_metrics(row: &Value) -> Option<PostMetrics> {
    if let Some(pm) = row.get("public_metrics").and_then(Value::as_object) {
        let m = PostMetrics {
            likes: pm.get("like_count").and_then(Value::as_u64),
            reposts: pm.get("retweet_count").and_then(Value::as_u64),
            replies: pm.get("reply_count").and_then(Value::as_u64),
            quotes: pm.get("quote_count").and_then(Value::as_u64),
            bookmarks: pm.get("bookmark_count").and_then(Value::as_u64),
        };
        if !m.is_empty() {
            return Some(m);
        }
    }
    if let Some(m) = row.get("metrics")
        && let Ok(parsed) = serde_json::from_value::<PostMetrics>(m.clone())
        && !parsed.is_empty()
    {
        return Some(parsed);
    }
    None
}

pub fn read_export(path: &Path, posts: &mut Posts) -> Result<()> {
    let raw = fs::read_to_string(path)?;
    let raw = raw.trim_start_matches('\u{feff}').trim();
    if raw.is_empty() {
        return Ok(());
    }

    if path.extension().is_some_and(|e| e == "jsonl") {
        let users = BTreeMap::new();
        for line in raw.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let value: Value = serde_json::from_str(line)?;
            let post = parse_x_post_row(&value, &users, None)?;
            merge_post(posts, post);
        }
        return Ok(());
    }

    let body = if raw.starts_with("window.YTD.") {
        raw.split_once('=')
            .ok_or("invalid X archive assignment")?
            .1
            .trim()
            .trim_end_matches(';')
    } else {
        raw
    };
    let wrapper: Value = serde_json::from_str(body)?;
    let response = wrapper.get("response").unwrap_or(&wrapper);
    let rows = ["posts", "data"]
        .into_iter()
        .find_map(|key| response.get(key).and_then(Value::as_array))
        .or_else(|| response.as_array());
    let Some(rows) = rows else {
        if response
            .pointer("/meta/result_count")
            .and_then(Value::as_u64)
            == Some(0)
            && response
                .get("errors")
                .is_none_or(|errors| errors.as_array().is_some_and(Vec::is_empty))
        {
            return Ok(());
        }
        return Err("export has no post array".into());
    };
    let users: BTreeMap<&str, &str> = response
        .pointer("/includes/users")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|user| Some((user.get("id")?.as_str()?, user.get("username")?.as_str()?)))
        .collect();
    let saved =
        str_field(&wrapper, &["day", "captured_at", "fetchedAt"]).and_then(extract_iso_date);
    for row in rows {
        let post = parse_x_post_row(row, &users, saved.as_deref())?;
        merge_post(posts, post);
    }
    Ok(())
}

/// Seed bookmarks from existing Markdown notes in a vault (e.g. notes tagged `x-bookmark`).
pub fn read_vault_bookmarks(vault: &Path, posts: &mut Posts) -> Result<usize> {
    let mut paths = Vec::new();
    for folder in ["Inbox", "Ideas", "Projects", "Reference"] {
        let dir = vault.join(folder);
        if dir.is_dir() {
            collect_files(&dir, &mut paths)?;
        }
    }
    if paths.is_empty() {
        collect_files(vault, &mut paths)?;
    }

    let mut found = 0;
    for path in paths
        .iter()
        .filter(|p| p.extension().is_some_and(|e| e == "md"))
    {
        let body = fs::read_to_string(path)?;
        let frontmatter = body
            .strip_prefix("---\n")
            .and_then(|rest| rest.split_once("\n---"))
            .map_or("", |(meta, _)| meta);
        let is_bookmark_note = frontmatter.contains("x-bookmark")
            || frontmatter.to_ascii_lowercase().contains("x bookmark");
        if !is_bookmark_note {
            continue;
        }
        let created = frontmatter
            .lines()
            .find_map(|l| l.strip_prefix("created:"))
            .map(str::trim)
            .and_then(extract_iso_date);
        let title = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();

        let frontmatter_sources: String = frontmatter
            .lines()
            .filter(|line| {
                line.starts_with("source_url:")
                    || line.starts_with("source:")
                    || line.starts_with("x_bookmark_urls:")
            })
            .collect::<Vec<_>>()
            .join("\n");

        let mut urls: Vec<String> = STATUS_RE
            .captures_iter(&frontmatter_sources)
            .map(|cap| cap[0].to_owned())
            .collect();
        if urls.is_empty()
            && let Some(cap) = STATUS_RE.captures(&body)
        {
            urls.push(cap[0].to_owned());
        }

        for full_url in urls {
            let Some(cap) = STATUS_RE.captures(&full_url) else {
                continue;
            };
            let id = &cap[1];
            let author = full_url
                .split('/')
                .nth(3)
                .filter(|h| *h != "i" && valid_handle(h));
            let post = Post {
                id: id.to_owned(),
                text: title.to_owned(),
                author_id: None,
                author: author.map(str::to_owned),
                created_at: None,
                first_saved: created.clone(),
                article_title: None,
                links: BTreeSet::new(),
                url: format!("https://x.com/{}/status/{id}", author.unwrap_or("i")),
                metrics: None,
            };
            if merge_post(posts, post) {
                found += 1;
            }
        }
    }
    Ok(found)
}

pub struct ImportSummary {
    pub files: usize,
    pub invalid_files: usize,
    pub likes: usize,
    pub new_likes: usize,
    pub bookmarks: usize,
    pub new_bookmarks: usize,
    pub newly_added_likes: Vec<Post>,
    pub newly_added_bookmarks: Vec<Post>,
}

pub fn select_files(sources: &[(PathBuf, Option<Kind>)]) -> Result<BTreeSet<(PathBuf, Kind)>> {
    let mut selected = BTreeSet::new();
    for (source, hint) in sources {
        let mut candidates = Vec::new();
        collect_files(source, &mut candidates)?;
        for path in candidates {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            let kind = Kind::from_filename(name).or_else(|| {
                hint.filter(|_| {
                    (name.ends_with(".json") || name.ends_with(".jsonl"))
                        && (extract_iso_date(name).is_some()
                            || matches!(name, "latest.json" | "imported.json"))
                })
            });
            if let Some(kind) = kind {
                selected.insert((path, kind));
            }
        }
    }
    Ok(selected)
}

pub fn import_into_archives(
    sources: &[(PathBuf, Option<Kind>)],
    vault_seed: Option<&Path>,
    likes: &mut Posts,
    bookmarks: &mut Posts,
) -> Result<ImportSummary> {
    let old_like_ids: BTreeSet<String> = likes.keys().cloned().collect();
    let old_bookmark_ids: BTreeSet<String> = bookmarks.keys().cloned().collect();

    let selected = select_files(sources)?;
    let mut errors = 0;
    for (path, kind) in &selected {
        // Parse each file into an isolated map so malformed input contributes no partial rows.
        let mut page = Posts::new();
        if let Err(error) = read_export(path, &mut page) {
            eprintln!("{}: {error}", path.display());
            errors += 1;
            continue;
        }
        let target = match kind {
            Kind::Likes => &mut *likes,
            Kind::Bookmarks => &mut *bookmarks,
        };
        for (_, post) in page {
            merge_post(target, post);
        }
    }

    if let Some(vault) = vault_seed {
        read_vault_bookmarks(vault, bookmarks)?;
    }

    let newly_added_likes: Vec<Post> = likes
        .iter()
        .filter(|(id, _)| !old_like_ids.contains(*id))
        .map(|(_, p)| p.clone())
        .collect();
    let newly_added_bookmarks: Vec<Post> = bookmarks
        .iter()
        .filter(|(id, _)| !old_bookmark_ids.contains(*id))
        .map(|(_, p)| p.clone())
        .collect();

    Ok(ImportSummary {
        files: selected.len(),
        invalid_files: errors,
        likes: likes.len(),
        new_likes: newly_added_likes.len(),
        bookmarks: bookmarks.len(),
        new_bookmarks: newly_added_bookmarks.len(),
        newly_added_likes,
        newly_added_bookmarks,
    })
}
