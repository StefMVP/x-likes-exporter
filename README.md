# x-likes-exporter

A single-binary Rust CLI that syncs X likes and bookmarks, imports local archives, and routes new posts through adapters.

## Why it stays cheap

X API v2 charges per post read and returns likes and bookmarks newest-first without `since_id`. Naive daily exports fetch 100 posts every run even when only a few posts are new.

`twitter-extractor sync` uses adaptive reverse-chronological pagination:

1. Start with a small page (`initial_page_size = 10`).
2. Stop as soon as a page contains `stop_after_known` (default `2`) already-archived post IDs.
3. If every post on the page is new, double the page size (`10 -> 20 -> 40 -> 80 -> 100`) to catch up quickly.
4. Enforce hard per-run caps (`--max-posts`, `--max-pages`) and flush the archive atomically after every page.
5. For historical catch-up, `--backfill` paginates with `max_results = 100` and saves the cursor so `--backfill --resume` never re-reads paid pages.

## Install

Requires Rust 1.89 or later.

```bash
git clone https://github.com/StefMVP/x-likes-exporter.git
cd x-likes-exporter
cargo build --locked --release
```

## Quick start

1. Create an X developer app with OAuth 2.0 enabled and register callback URL `http://127.0.0.1:8765/callback`.
2. Connect your account (requests `users.read`, `tweet.read`, `like.read`, `bookmark.read`, `offline.access`):

```bash
export X_CLIENT_ID="your-client-id"
export X_CLIENT_SECRET="your-client-secret"
twitter-extractor auth
```

3. Run an incremental sync:

```bash
twitter-extractor sync all
```

4. Backfill older likes or bookmarks with a budget cap:

```bash
twitter-extractor sync bookmarks --backfill --max-posts 300
twitter-extractor sync bookmarks --backfill --resume --max-posts 300
```

## Zero-cost local import

Import an official X data archive (`like.js`), saved X API JSON pages, JSONL streams, or existing Markdown vault notes tagged `x-bookmark`:

```bash
twitter-extractor import --source /path/to/x-archive/data/like.js
twitter-extractor import --source /path/to/saved-pages --from-vault /path/to/notes
```

Malformed files are reported without tainting valid files. Existing records are merged by post ID and never deleted.

## Adapters and plugins

Configure optional output sinks in `~/.config/twitter-extractor/config.toml` (see [config.example.toml](config.example.toml)):

- **`jsonl`**: Append newly synced or imported posts to a JSONL stream for `jq`, DuckDB, or SQLite.
- **`markdown`**: Write each new post as a Markdown note with YAML frontmatter into any Obsidian, Logseq, or Folio folder, skipping existing IDs.
- **`exec`**: Pipe newly synced posts as JSON to any external command or webhook script.

## Vault triage and automation gates

Find archived bookmarks not yet referenced in a Markdown vault:

```bash
twitter-extractor pending --vault /path/to/notes
```

Use `--gate` in scheduled agent or cron workflows: exits `0` when new bookmarks are waiting and `3` (with no output) when the vault is up to date.

```bash
twitter-extractor pending --vault /path/to/notes --gate
```

Other commands:

```bash
twitter-extractor status
twitter-extractor digest likes --limit 20
twitter-extractor export bookmarks --markdown-dir /path/to/notes/Inbox
```

## Linux systemd deployment

```bash
./scripts/deploy.sh
```

This installs the compiled binary behind a stable `~/.local/lib/twitter-extractor/current` symlink, links `~/.local/bin/twitter-extractor`, and enables a daily `twitter-extractor.timer`. Set `TWITTER_EXTRACTOR_BACKUP_DIR` to copy archives to a mounted backup drive after each run.

## Archive layout

- `~/.local/share/twitter-extractor/x-likes-archive/imported.json` — canonical merged likes
- `~/.local/share/twitter-extractor/x-bookmarks-archive/imported.json` — canonical merged bookmarks
- `~/.local/share/twitter-extractor/x-likes/latest.json` and `YYYY-MM-DD.json` — daily compatibility snapshots
- `~/.local/share/twitter-extractor/sync-state.json` — watermarks and resumable backfill cursors

License: [MIT](LICENSE).
