use crate::{
    config::{SinkConfig, expand_tilde},
    model::{Kind, Post, Result},
};
use serde_json::json;
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

pub trait Sink {
    fn name(&self) -> &'static str;
    fn emit(&self, kind: Kind, posts: &[Post]) -> Result<usize>;
}

pub struct JsonlSink {
    pub path: std::path::PathBuf,
}

impl Sink for JsonlSink {
    fn name(&self) -> &'static str {
        "jsonl"
    }

    fn emit(&self, kind: Kind, posts: &[Post]) -> Result<usize> {
        if posts.is_empty() {
            return Ok(0);
        }
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        for post in posts {
            let line = serde_json::to_string(&json!({
                "kind": kind.name(),
                "post": post,
            }))?;
            writeln!(file, "{line}")?;
        }
        file.sync_all()?;
        Ok(posts.len())
    }
}

pub struct MarkdownSink {
    pub dir: std::path::PathBuf,
    pub tag: Option<String>,
}

impl Sink for MarkdownSink {
    fn name(&self) -> &'static str {
        "markdown"
    }

    fn emit(&self, kind: Kind, posts: &[Post]) -> Result<usize> {
        if posts.is_empty() {
            return Ok(0);
        }
        fs::create_dir_all(&self.dir)?;
        let tag = self.tag.as_deref().unwrap_or(match kind {
            Kind::Likes => "x-like",
            Kind::Bookmarks => "x-bookmark",
        });
        let mut written = 0usize;
        for post in posts {
            let filename = format!("x-{}-{}.md", kind.name(), post.id);
            let target = self.dir.join(filename);
            if target.exists() {
                continue;
            }
            let author = post.author.as_deref().unwrap_or("unknown");
            let saved = post.first_saved.as_deref().unwrap_or("");
            let mut md = String::new();
            md.push_str("---\n");
            md.push_str(&format!("source_url: {}\n", post.url));
            md.push_str(&format!("author: {author}\n"));
            md.push_str(&format!("tags: [{tag}]\n"));
            if !saved.is_empty() {
                md.push_str(&format!("created: {saved}\n"));
            }
            md.push_str("---\n\n");
            if let Some(title) = &post.article_title {
                md.push_str(&format!("# {title}\n\n"));
            }
            md.push_str(&post.text);
            md.push('\n');
            if !post.links.is_empty() {
                md.push_str("\n## Links\n");
                for link in &post.links {
                    md.push_str(&format!("- {link}\n"));
                }
            }
            fs::write(&target, md)?;
            written += 1;
        }
        Ok(written)
    }
}

pub struct ExecSink {
    pub command: Vec<String>,
}

impl Sink for ExecSink {
    fn name(&self) -> &'static str {
        "exec"
    }

    fn emit(&self, kind: Kind, posts: &[Post]) -> Result<usize> {
        if posts.is_empty() || self.command.is_empty() {
            return Ok(0);
        }
        let payload = serde_json::to_vec(&json!({
            "kind": kind.name(),
            "count": posts.len(),
            "posts": posts,
        }))?;
        let mut child = Command::new(&self.command[0])
            .args(&self.command[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(&payload)?;
        }
        let status = child.wait()?;
        if !status.success() {
            return Err(format!("exec sink '{}' exited with {status}", self.command[0]).into());
        }
        Ok(posts.len())
    }
}

pub fn dispatch_sinks(
    sinks: &[SinkConfig],
    kind: Kind,
    posts: &[Post],
) -> Result<Vec<(String, usize)>> {
    if posts.is_empty() {
        return Ok(Vec::new());
    }
    let mut results = Vec::new();
    for cfg in sinks {
        let allowed = match cfg {
            SinkConfig::Jsonl { kinds, .. }
            | SinkConfig::Markdown { kinds, .. }
            | SinkConfig::Exec { kinds, .. } => kinds.is_empty() || kinds.contains(&kind),
        };
        if !allowed {
            continue;
        }
        let (name, count) = match cfg {
            SinkConfig::Jsonl { path, .. } => {
                let sink = JsonlSink {
                    path: expand_tilde(path)?,
                };
                (sink.name().to_owned(), sink.emit(kind, posts)?)
            }
            SinkConfig::Markdown { dir, tag, .. } => {
                let sink = MarkdownSink {
                    dir: expand_tilde(dir)?,
                    tag: tag.clone(),
                };
                (sink.name().to_owned(), sink.emit(kind, posts)?)
            }
            SinkConfig::Exec { command, .. } => {
                let sink = ExecSink {
                    command: command.clone(),
                };
                (sink.name().to_owned(), sink.emit(kind, posts)?)
            }
        };
        results.push((name, count));
    }
    Ok(results)
}

pub fn export_markdown_dir(
    dir: &Path,
    kind: Kind,
    posts: &[Post],
    tag: Option<String>,
) -> Result<usize> {
    let sink = MarkdownSink {
        dir: dir.to_path_buf(),
        tag,
    };
    sink.emit(kind, posts)
}
