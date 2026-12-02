mod adapters;
mod auth;
mod config;
mod import;
mod model;
mod vault;
mod x_api;

use crate::{
    adapters::{dispatch_sinks, export_markdown_dir},
    auth::{DEFAULT_API_BASE, DEFAULT_TOKEN_URL, load_auth, run_oauth_authorize},
    config::{default_auth_file, default_data_dir, default_state_dir, expand_tilde, load_config},
    import::{import_into_archives, load_archive},
    model::{Kind, Result, acquire_lock, load_sync_state, write_archive},
    vault::{covered_post_ids, pending_posts, unseen_digest},
    x_api::{SyncOptions, sync_kind},
};
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::json;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "twitter-extractor",
    version,
    about = "Durable, cost-minimizing X likes and bookmarks sync, archive importer, and adapter pipeline"
)]
struct Cli {
    /// Path to TOML config file (default: ~/.config/twitter-extractor/config.toml).
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// Archive data directory (default: ~/.local/share/twitter-extractor).
    #[arg(long, global = true)]
    root: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum TargetKind {
    Likes,
    Bookmarks,
    All,
}

impl TargetKind {
    fn to_kinds(self) -> Vec<Kind> {
        match self {
            Self::Likes => vec![Kind::Likes],
            Self::Bookmarks => vec![Kind::Bookmarks],
            Self::All => vec![Kind::Likes, Kind::Bookmarks],
        }
    }
}

#[derive(Subcommand)]
enum Command {
    /// Connect your X account via OAuth 2.0 PKCE (requests like.read and bookmark.read).
    Auth {
        #[arg(long)]
        auth_file: Option<PathBuf>,
        #[arg(long, env = "X_CLIENT_ID")]
        client_id: Option<String>,
        #[arg(long, env = "X_CLIENT_SECRET")]
        client_secret: Option<String>,
        #[arg(long, default_value_t = 8765)]
        port: u16,
        /// Override OAuth scopes (space-separated or repeated).
        #[arg(long)]
        scope: Vec<String>,
    },
    /// Sync likes and/or bookmarks from X API v2 with adaptive small-page early-stop.
    Sync {
        #[arg(value_enum, default_value_t = TargetKind::All)]
        target: TargetKind,
        #[arg(long)]
        auth_file: Option<PathBuf>,
        /// Starting page size for incremental sync (5..=100). Doubles only when all posts are new.
        #[arg(long)]
        initial_page_size: Option<usize>,
        /// Hard budget cap on API posts read per target in one run.
        #[arg(long)]
        max_posts: Option<usize>,
        /// Hard cap on API pages fetched per target in one run.
        #[arg(long)]
        max_pages: Option<usize>,
        /// Stop incremental pagination once a page contains at least this many already-archived IDs.
        #[arg(long)]
        stop_after_known: Option<usize>,
        /// Paginate backwards through history with max_results=100, saving resumable cursors.
        #[arg(long)]
        backfill: bool,
        /// Resume a previous backfill from the saved pagination cursor.
        #[arg(long)]
        resume: bool,
        /// IANA time zone for daily snapshot filenames (e.g. America/Chicago).
        #[arg(long)]
        time_zone: Option<String>,
        /// Override X API base URL (for testing or proxies).
        #[arg(long, hide = true)]
        api_base: Option<String>,
        /// Override OAuth token URL (for testing).
        #[arg(long, hide = true)]
        token_url: Option<String>,
    },
    /// Import locally saved X archives, snapshots, or JSON/JSONL files at zero API cost.
    Import {
        /// File or directory of saved exports. May be repeated.
        #[arg(long)]
        source: Vec<PathBuf>,
        /// Also seed bookmark IDs from existing Markdown notes in a vault.
        #[arg(long)]
        from_vault: Option<PathBuf>,
        /// Import configured sources from config.toml.
        #[arg(long)]
        use_config_sources: bool,
    },
    /// List archived bookmarks not yet referenced in a Markdown vault.
    Pending {
        #[arg(long)]
        vault: Option<PathBuf>,
        /// Exit 3 when there are no pending bookmarks and suppress JSON output.
        #[arg(long)]
        gate: bool,
        /// Limit the number of pending posts returned.
        #[arg(long)]
        limit: Option<usize>,
    },
    /// Show recent unseen posts from the local archive.
    Digest {
        #[arg(value_enum, default_value_t = TargetKind::Likes)]
        target: TargetKind,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Do not update the seen cursor.
        #[arg(long)]
        dry_run: bool,
    },
    /// Export archived posts through a built-in adapter (e.g. Markdown notes).
    Export {
        #[arg(value_enum, default_value_t = TargetKind::Bookmarks)]
        target: TargetKind,
        #[arg(long)]
        markdown_dir: PathBuf,
        #[arg(long)]
        tag: Option<String>,
    },
    /// Print archive counts, sync state, and OAuth status.
    Status {
        #[arg(long)]
        auth_file: Option<PathBuf>,
        #[arg(long)]
        vault: Option<PathBuf>,
    },
}

fn run() -> Result<u8> {
    let cli = Cli::parse();
    let cfg = load_config(cli.config.as_deref())?;
    let root = match cli.root.or(cfg.data_dir.clone()) {
        Some(p) => expand_tilde(&p)?,
        None => default_data_dir()?,
    };

    match cli.command {
        Command::Auth {
            auth_file,
            client_id,
            client_secret,
            port,
            scope,
        } => {
            let auth_path = match auth_file.or(cfg.auth_file.clone()) {
                Some(p) => expand_tilde(&p)?,
                None => default_auth_file()?,
            };
            let record = run_oauth_authorize(&auth_path, client_id, client_secret, port, &scope)?;
            println!(
                "{}",
                json!({
                    "status": "authorized",
                    "userId": record.user_id,
                    "username": record.username,
                    "scopes": record.scopes,
                    "authFile": auth_path,
                })
            );
        }

        Command::Sync {
            target,
            auth_file,
            initial_page_size,
            max_posts,
            max_pages,
            stop_after_known,
            backfill,
            resume,
            time_zone,
            api_base,
            token_url,
        } => {
            let _lock = acquire_lock(&root)?;
            let auth_path = match auth_file.or(cfg.auth_file.clone()) {
                Some(p) => expand_tilde(&p)?,
                None => default_auth_file()?,
            };
            let opts = SyncOptions {
                initial_page_size: initial_page_size.unwrap_or(cfg.sync.initial_page_size),
                max_posts: max_posts.unwrap_or(cfg.sync.max_posts),
                max_pages: max_pages.unwrap_or(cfg.sync.max_pages),
                stop_after_known: stop_after_known.unwrap_or(cfg.sync.stop_after_known),
                backfill,
                resume,
                write_daily_snapshot: cfg.sync.write_daily_snapshot,
                time_zone: time_zone
                    .or(cfg.time_zone.clone())
                    .unwrap_or_else(|| "UTC".to_owned()),
                api_base: api_base.unwrap_or_else(|| DEFAULT_API_BASE.to_owned()),
                token_url: token_url.unwrap_or_else(|| DEFAULT_TOKEN_URL.to_owned()),
            };

            let mut state = load_sync_state(&root)?;
            let mut reports = Vec::new();
            let mut sink_results = Vec::new();

            for kind in target.to_kinds() {
                let mut archive = load_archive(&root, kind)?;
                let outcome = sync_kind(&root, &auth_path, kind, &mut archive, &mut state, &opts)?;
                if !outcome.newly_added.is_empty() && !cfg.sinks.is_empty() {
                    let emitted = dispatch_sinks(&cfg.sinks, kind, &outcome.newly_added)?;
                    for (sink_name, count) in emitted {
                        sink_results.push(json!({
                            "kind": kind.name(),
                            "sink": sink_name,
                            "emitted": count,
                        }));
                    }
                }
                reports.push(outcome.report);
            }

            println!(
                "{}",
                json!({
                    "results": reports,
                    "sinks": sink_results,
                })
            );
        }

        Command::Import {
            source,
            from_vault,
            use_config_sources,
        } => {
            let _lock = acquire_lock(&root)?;
            let mut sources: Vec<(PathBuf, Option<Kind>)> = Vec::new();
            if use_config_sources || (source.is_empty() && from_vault.is_none()) {
                for entry in &cfg.import.sources {
                    sources.push((expand_tilde(&entry.path)?, entry.kind));
                }
                let incoming = root.join("incoming");
                if incoming.is_dir() {
                    sources.push((incoming, None));
                }
            }
            for s in source {
                sources.push((expand_tilde(&s)?, None));
            }
            let vault_seed = match from_vault {
                Some(p) => Some(expand_tilde(&p)?),
                None => None,
            };
            if sources.is_empty() && vault_seed.is_none() {
                return Err(
                    "no import sources provided; pass --source, --from-vault, or configure [import] in config.toml"
                        .into(),
                );
            }

            let mut likes = load_archive(&root, Kind::Likes)?;
            let mut bookmarks = load_archive(&root, Kind::Bookmarks)?;
            let summary =
                import_into_archives(&sources, vault_seed.as_deref(), &mut likes, &mut bookmarks)?;
            let wrote_likes = write_archive(&root, Kind::Likes, &likes)?;
            let wrote_bookmarks = write_archive(&root, Kind::Bookmarks, &bookmarks)?;

            if !cfg.sinks.is_empty() {
                let _ = dispatch_sinks(&cfg.sinks, Kind::Likes, &summary.newly_added_likes)?;
                let _ =
                    dispatch_sinks(&cfg.sinks, Kind::Bookmarks, &summary.newly_added_bookmarks)?;
            }

            println!(
                "{}",
                json!({
                    "files": summary.files,
                    "invalid_files": summary.invalid_files,
                    "likes": summary.likes,
                    "new_likes": summary.new_likes,
                    "bookmarks": summary.bookmarks,
                    "new_bookmarks": summary.new_bookmarks,
                    "archives_changed": wrote_likes || wrote_bookmarks,
                })
            );
            if summary.invalid_files > 0 {
                return Err("some exports could not be read".into());
            }
        }

        Command::Pending { vault, gate, limit } => {
            let vault_path = match vault.or(cfg.vault.clone()) {
                Some(p) => expand_tilde(&p)?,
                None => return Err("pass --vault or set vault in config.toml".into()),
            };
            let covered = covered_post_ids(&vault_path)?;
            let bookmarks = load_archive(&root, Kind::Bookmarks)?;
            let mut pending = pending_posts(&bookmarks, &covered);
            if gate {
                return Ok(if pending.is_empty() { 3 } else { 0 });
            }
            let total = pending.len();
            pending.truncate(limit.unwrap_or(total));
            println!(
                "{}",
                json!({
                    "bookmarks": bookmarks.len(),
                    "covered": bookmarks.len() - total,
                    "pending": total,
                    "posts": pending,
                })
            );
        }

        Command::Digest {
            target,
            limit,
            dry_run,
        } => {
            let state_dir = default_state_dir()?;
            let mut out = Vec::new();
            for kind in target.to_kinds() {
                let archive = load_archive(&root, kind)?;
                let posts = unseen_digest(&state_dir, kind, &archive, limit, !dry_run)?;
                out.push(json!({
                    "kind": kind.name(),
                    "count": posts.len(),
                    "posts": posts,
                }));
            }
            println!("{}", json!({ "digest": out }));
        }

        Command::Export {
            target,
            markdown_dir,
            tag,
        } => {
            let dir = expand_tilde(&markdown_dir)?;
            let mut exported = 0usize;
            for kind in target.to_kinds() {
                let archive = load_archive(&root, kind)?;
                let posts: Vec<_> = archive.into_values().collect();
                exported += export_markdown_dir(&dir, kind, &posts, tag.clone())?;
            }
            println!("{}", json!({ "exported": exported, "dir": dir }));
        }

        Command::Status { auth_file, vault } => {
            let likes = load_archive(&root, Kind::Likes)?;
            let bookmarks = load_archive(&root, Kind::Bookmarks)?;
            let state = load_sync_state(&root)?;
            let auth_path = match auth_file.or(cfg.auth_file.clone()) {
                Some(p) => expand_tilde(&p)?,
                None => default_auth_file()?,
            };
            let auth_status = match load_auth(&auth_path) {
                Ok(a) => json!({
                    "configured": true,
                    "path": auth_path,
                    "username": a.username,
                    "scopes": a.scopes,
                    "hasLikeRead": a.has_scope("like.read"),
                    "hasBookmarkRead": a.has_scope("bookmark.read"),
                }),
                Err(_) => json!({
                    "configured": false,
                    "path": auth_path,
                }),
            };
            let pending_count = match vault.or(cfg.vault.clone()) {
                Some(p) => {
                    let vp = expand_tilde(&p)?;
                    covered_post_ids(&vp)
                        .ok()
                        .map(|covered| pending_posts(&bookmarks, &covered).len())
                }
                None => None,
            };
            println!(
                "{}",
                json!({
                    "dataDir": root,
                    "likes": likes.len(),
                    "bookmarks": bookmarks.len(),
                    "pendingBookmarks": pending_count,
                    "syncState": state,
                    "auth": auth_status,
                })
            );
        }
    }

    Ok(0)
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(code) => code.into(),
        Err(error) => {
            eprintln!("twitter-extractor: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
