<p align="center">
  <img src="docs/readme/banner.png" alt="x-likes-exporter: keep your X likes and bookmarks in a local archive" width="100%">
</p>

<p align="center">
  <b>Sync your X likes and bookmarks to a local archive, and read as few posts as possible.</b><br>
  One Rust binary. Import X archives at no API cost. Send new posts to JSONL, Markdown or your own script.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/license-MIT-3dd68c?style=flat-square" alt="MIT license">
  <img src="https://img.shields.io/badge/Rust-1.89%2B-f74c00?style=flat-square&logo=rust&logoColor=white" alt="Rust 1.89 or later">
  <img src="https://img.shields.io/badge/X%20API-v2%2C%20OAuth%202.0%20PKCE-1f2328?style=flat-square&logo=x&logoColor=white" alt="X API v2 with OAuth 2.0 PKCE">
  <img src="https://img.shields.io/badge/install-single%20binary-8e8e93?style=flat-square" alt="Single binary">
</p>

<p align="center">
  <img src="docs/readme/demo.webp" alt="Import an archive, sync new posts, list pending bookmarks, export them as Markdown notes" width="100%">
</p>

## Why

- **Small reads.** Sync starts with a page of 10 posts and stops when it finds posts that it already has.
- **Hard caps.** Each run has a limit on posts and pages. A long backfill continues from a saved cursor.
- **Free import.** Merge the `like.js` file from your X archive, saved API pages and JSONL files. No API calls.
- **No data loss.** The tool merges posts by ID and never deletes them. Sync writes the archive atomically after each page.
- **Adapters.** Send each new post to a JSONL file, a Markdown note or a command of your choice.
- **Automation gates.** `pending --gate` exits `0` when bookmarks wait for notes, and `3` when none wait.

The X API counts each post that you read, and the likes and bookmarks endpoints have no `since_id`. A daily export that asks for 100 posts reads 100 posts, also when only 3 are new.

<table>
  <tr>
    <td align="center" width="50%">
      <picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/sync-dark.png"><img src="docs/readme/sync-light.png" alt="Sync reads one page of 10 posts for each kind and stops at known posts"></picture>
      <br><b>Sync</b><br><sub>Stops at known posts</sub>
    </td>
    <td align="center" width="50%">
      <picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/import-dark.png"><img src="docs/readme/import-light.png" alt="Import of an X archive like.js file and a saved bookmarks page"></picture>
      <br><b>Import</b><br><sub>Archives at no cost</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/pending-dark.png"><img src="docs/readme/pending-light.png" alt="Pending bookmarks that no note in the vault covers"></picture>
      <br><b>Pending</b><br><sub>Bookmarks without notes</sub>
    </td>
    <td align="center" width="50%">
      <picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/notes-dark.png"><img src="docs/readme/notes-light.png" alt="A Markdown note with frontmatter, made from a bookmark"></picture>
      <br><b>Notes</b><br><sub>Markdown with frontmatter</sub>
    </td>
  </tr>
</table>

## Quick start

You need [Rust](https://rustup.rs) 1.89 or later and an [X developer app](https://developer.x.com) with OAuth 2.0. Add the callback URL `http://127.0.0.1:8765/callback` to the app.

```sh
cargo install --locked --git https://github.com/StefMVP/x-likes-exporter
export X_CLIENT_ID=your-client-id
export X_CLIENT_SECRET=your-client-secret   # only for a confidential client
twitter-extractor auth                      # open the printed URL and approve
twitter-extractor sync all
```

`sync` prints a JSON report. The archives are in `~/.local/share/twitter-extractor`. Run `twitter-extractor status` to see the counts.

For older posts, use a backfill with a cap. Run the same command with `--resume` to continue:

```sh
twitter-extractor sync bookmarks --backfill --max-posts 300
twitter-extractor sync bookmarks --backfill --resume --max-posts 300
```

## Try it without the API

Download your X archive (**Settings and privacy › Your account › Download an archive of your data**). Then import its likes:

```sh
twitter-extractor import --source /path/to/x-archive/data/like.js
twitter-extractor digest likes --limit 5
```

## Compared with other tools

| Tool | Setup | API cost | Runs on a schedule | Output |
| --- | --- | --- | --- | --- |
| **x-likes-exporter** | X developer app | Pay per post read; import is free | Yes | JSONL, Markdown, your script |
| [X data archive](https://help.x.com/en/managing-your-account/accessing-your-x-data) | None | None | No | HTML, JSON |
| [twitter-web-exporter](https://github.com/prinsss/twitter-web-exporter) | Userscript manager | None | No | JSON, CSV, HTML |
| [X API](https://docs.x.com/x-api/getting-started/pricing) | X developer app and your code | Pay per post read | Your code | JSON |

Use x-likes-exporter to keep a local copy up to date each day with few paid reads. For one full copy at no API cost, use the X data archive or twitter-web-exporter.

## Configure

Put the settings in `~/.config/twitter-extractor/config.toml`. All settings are optional. See [config.example.toml](config.example.toml).

```toml
data_dir = "~/.local/share/twitter-extractor"       # archives and sync state
auth_file = "~/.config/twitter-extractor/x-oauth.json"
time_zone = "UTC"                                    # IANA zone for daily snapshot names
vault = "~/Notes"                                    # Markdown vault for pending and status

[sync]
initial_page_size = 10      # first page size (5 to 100); doubles when all posts on a page are new
max_posts = 100             # cap on posts read for each kind in one run
max_pages = 10              # cap on pages for each kind in one run
stop_after_known = 2        # stop when a page has this many known posts
write_daily_snapshot = true # also write x-likes/YYYY-MM-DD.json and latest.json

[import]
sources = [{ path = "~/Downloads/x-archive/data/like.js", kind = "likes" }]

[[sinks]]                   # append new posts as JSON lines
type = "jsonl"
path = "~/.local/share/twitter-extractor/stream.jsonl"

[[sinks]]                   # one Markdown note for each new bookmark
type = "markdown"
dir = "~/Notes/Inbox"
kinds = ["bookmarks"]
tag = "x-bookmark"

[[sinks]]                   # send new posts as JSON on stdin
type = "exec"
command = ["python3", "/path/to/hook.py"]
```

Sinks run after `sync` and `import` for posts that are new to the archive. A sink without `kinds` gets likes and bookmarks.

<details>
<summary><b>How sync keeps reads low</b></summary>

1. Incremental sync asks for `initial_page_size` posts, newest first.
2. It stops when a page has `stop_after_known` posts that are already in the archive.
3. When all posts on a page are new, it doubles the next page size: 10, 20, 40, 80, 100.
4. It stops at `max_posts` or `max_pages`. On HTTP 429 it stops and keeps the progress. The report gives the reset time when X sends it.
5. `--backfill` reads pages of 100 and saves the cursor after each page. `--resume` starts from that cursor.

The tool writes the archive and the sync state after each page. An interrupted run does not lose the posts that it read.

</details>

<details>
<summary><b>Commands</b></summary>

| Command | Use |
| --- | --- |
| `auth` | Connect your X account. Scopes: `users.read tweet.read like.read bookmark.read offline.access`. |
| `sync [likes\|bookmarks\|all]` | Get new posts from the X API. |
| `import --source PATH` | Merge local files. Repeat `--source`. `--from-vault DIR` adds bookmarks from notes tagged `x-bookmark`. |
| `pending --vault DIR` | List archived bookmarks that no note covers. `--gate` prints nothing and exits `3` when none wait. |
| `digest [likes\|bookmarks\|all]` | Show posts that you did not see before. `--dry-run` keeps them unseen. |
| `export [likes\|bookmarks\|all] --markdown-dir DIR` | Write one Markdown note for each post. Existing notes stay. |
| `status` | Show counts, sync state and OAuth state. |

Run `twitter-extractor <command> --help` for all options.

</details>

<details>
<summary><b>Import formats</b></summary>

- The `like.js` file from the X archive (a `window.YTD...` assignment).
- Saved X API v2 pages (`{"data": [...], "includes": {...}}`) and JSON arrays of posts.
- JSONL files with one post on each line.
- Markdown notes with `x-bookmark` in the frontmatter (`--from-vault`).

A directory source is read recursively. The file name selects the kind: it must start with `like`, `likes`, `bookmark` or `bookmarks`, then `-`, `_` or the extension (`.js`, `.json`, `.jsonl`, `.txt`). With no `--source`, `import` reads the `[import]` sources and `<data_dir>/incoming`. The tool reports a file that it cannot read and does not merge any part of it.

</details>

<details>
<summary><b>Vault notes</b></summary>

`pending` and `status` read the `Inbox`, `Ideas`, `Projects` and `Reference` folders of the vault. If none exist, they read the full vault. A note covers a post when a `source_url:`, `source:` or `x_bookmark_urls:` line in its frontmatter has the post URL. When these lines have no post URL and the frontmatter has `x-bookmark`, the first post URL in the body covers the post.

</details>

<details>
<summary><b>Files</b></summary>

| Path under `~/.local/share/twitter-extractor` | Content |
| --- | --- |
| `x-likes-archive/imported.json` | All likes |
| `x-bookmarks-archive/imported.json` | All bookmarks |
| `x-likes/latest.json`, `x-likes/YYYY-MM-DD.json` | The newest page of likes from each sync |
| `sync-state.json` | Last sync, newest IDs and backfill cursors |

The tool uses `XDG_DATA_HOME`, `XDG_CONFIG_HOME` and `XDG_STATE_HOME` when they are set. `digest` keeps its seen list in `~/.local/state/twitter-extractor`.

</details>

<details>
<summary><b>Run each day with systemd (Linux)</b></summary>

```sh
scripts/deploy.sh
```

The script builds the binary and installs it in `~/.local/lib/twitter-extractor/releases/<commit>` behind a `current` symlink. It links `~/.local/bin/twitter-extractor` and enables `twitter-extractor.timer`, which runs `sync all` each day.

- `TWITTER_EXTRACTOR_SCHEDULE` sets the timer (default `*-*-* 05:00:00 America/Chicago`).
- `TWITTER_EXTRACTOR_BACKUP_DIR` copies the archives to that folder after each run.

</details>

<details>
<summary><b>Security</b></summary>

- The OAuth scopes are read-only. The `auth` flow uses PKCE and checks the `state` value. The callback listens on `127.0.0.1` only.
- The token file, archives and sync state have mode `0600`.
- An `exec` sink runs the command that you configure. Use only commands that you trust.

</details>

## Develop

```sh
cargo test --locked
cargo clippy --all-targets -- -D warnings
uv run scripts/readme_media.py            # README images; needs jq, Chromium, ImageMagick, ffmpeg
```

The tests and the README images use a local fake X API. They do not call X.

## License

[MIT](LICENSE)
