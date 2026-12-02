use crate::{
    import::{STATUS_RE, collect_files},
    model::{Kind, Post, Posts, Result, atomic_write_private},
};
use serde_json::json;
use std::{collections::BTreeSet, fs, path::Path};

pub fn covered_post_ids(vault: &Path) -> Result<BTreeSet<String>> {
    if !vault.is_dir() {
        return Err(format!("vault directory not found: {}", vault.display()).into());
    }
    let mut paths = Vec::new();
    let standard = ["Inbox", "Ideas", "Projects", "Reference"];
    let has_standard = standard.iter().any(|f| vault.join(f).is_dir());
    if has_standard {
        for folder in standard {
            let dir = vault.join(folder);
            if dir.is_dir() {
                collect_files(&dir, &mut paths)?;
            }
        }
    } else {
        collect_files(vault, &mut paths)?;
    }

    let mut covered = BTreeSet::new();
    for path in paths
        .iter()
        .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
    {
        let body = fs::read_to_string(path)?;
        let frontmatter = body
            .strip_prefix("---\n")
            .and_then(|rest| rest.split_once("\n---"))
            .map_or("", |(meta, _)| meta);
        let source = frontmatter
            .lines()
            .filter(|line| {
                line.starts_with("source_url:")
                    || line.starts_with("source:")
                    || line.starts_with("x_bookmark_urls:")
            })
            .collect::<Vec<_>>()
            .join("\n");
        covered.extend(STATUS_RE.captures_iter(&source).map(|m| m[1].to_owned()));
        if !STATUS_RE.is_match(&source)
            && (frontmatter.contains("x-bookmark")
                || source.to_ascii_lowercase().contains("x bookmark"))
            && let Some(link) = STATUS_RE.captures(&body)
        {
            covered.insert(link[1].to_owned());
        }
    }
    Ok(covered)
}

pub fn pending_posts<'a>(archive: &'a Posts, covered: &BTreeSet<String>) -> Vec<&'a Post> {
    let mut pending: Vec<&Post> = archive
        .values()
        .filter(|post| !covered.contains(&post.id))
        .collect();
    pending.sort_by(|a, b| {
        b.first_saved
            .cmp(&a.first_saved)
            .then_with(|| b.id.len().cmp(&a.id.len()))
            .then_with(|| b.id.cmp(&a.id))
    });
    pending
}

pub fn unseen_digest(
    state_dir: &Path,
    kind: Kind,
    archive: &Posts,
    limit: usize,
    mark_seen: bool,
) -> Result<Vec<Post>> {
    let seen_file = state_dir.join(format!("seen-{}.json", kind.name()));
    let mut seen: BTreeSet<String> = if seen_file.try_exists()? {
        let raw = fs::read_to_string(&seen_file)?;
        serde_json::from_str(&raw).unwrap_or_default()
    } else {
        BTreeSet::new()
    };

    let mut unseen: Vec<&Post> = archive
        .values()
        .filter(|post| !seen.contains(&post.id))
        .collect();
    unseen.sort_by(|a, b| {
        b.first_saved
            .cmp(&a.first_saved)
            .then_with(|| b.id.len().cmp(&a.id.len()))
            .then_with(|| b.id.cmp(&a.id))
    });
    unseen.truncate(limit);
    let selected: Vec<Post> = unseen.into_iter().cloned().collect();

    if mark_seen && !selected.is_empty() {
        for post in &selected {
            seen.insert(post.id.clone());
        }
        let mut data = serde_json::to_vec_pretty(&json!(seen))?;
        data.push(b'\n');
        let _ = atomic_write_private(&seen_file, &data)?;
    }

    Ok(selected)
}
