use crate::{
    auth::{DEFAULT_API_BASE, DEFAULT_TOKEN_URL, refresh_token_if_needed},
    import::parse_x_post_row,
    model::{
        Kind, Post, Posts, Result, SyncState, atomic_write_private, merge_post, save_sync_state,
        write_archive,
    },
};
use jiff::{Timestamp, tz::TimeZone};
use reqwest::blocking::Client;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::Duration,
};

#[derive(Clone, Debug)]
pub struct SyncOptions {
    pub initial_page_size: usize,
    pub max_posts: usize,
    pub max_pages: usize,
    pub stop_after_known: usize,
    pub backfill: bool,
    pub resume: bool,
    pub write_daily_snapshot: bool,
    pub time_zone: String,
    pub api_base: String,
    pub token_url: String,
}

impl Default for SyncOptions {
    fn default() -> Self {
        Self {
            initial_page_size: 10,
            max_posts: 100,
            max_pages: 10,
            stop_after_known: 2,
            backfill: false,
            resume: false,
            write_daily_snapshot: true,
            time_zone: "UTC".to_owned(),
            api_base: DEFAULT_API_BASE.to_owned(),
            token_url: DEFAULT_TOKEN_URL.to_owned(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncKindReport {
    pub kind: Kind,
    pub status: String,
    pub pages_fetched: usize,
    pub api_posts_read: usize,
    pub new_posts: usize,
    pub total_archived: usize,
    pub stopped_reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

pub struct SyncOutcome {
    pub report: SyncKindReport,
    pub newly_added: Vec<Post>,
}

fn current_day_in_tz(tz_name: &str) -> Result<String> {
    let tz = TimeZone::get(tz_name).map_err(|_| format!("invalid IANA time zone: {tz_name}"))?;
    let zoned = Timestamp::now().to_zoned(tz);
    Ok(zoned.strftime("%Y-%m-%d").to_string())
}

fn endpoint_for(api_base: &str, user_id: &str, kind: Kind) -> String {
    let base = api_base.trim_end_matches('/');
    match kind {
        Kind::Likes => format!("{base}/2/users/{user_id}/liked_tweets"),
        Kind::Bookmarks => format!("{base}/2/users/{user_id}/bookmarks"),
    }
}

/// Adaptive reverse-chronological sync:
/// - Incremental mode starts with a small page (`initial_page_size`, default 10) and stops
///   as soon as `stop_after_known` already-archived IDs appear on a page. If every post on
///   a page is new, it doubles page size (10 -> 20 -> 40 -> 80 -> 100) to catch up quickly.
/// - Backfill mode uses `max_results = 100` (fewest requests) and saves `backfill_next_token`
///   after every page so interrupted or rate-limited runs resume without re-reading paid pages.
/// - Both modes enforce hard `max_posts` and `max_pages` caps and persist atomically after each page.
pub fn sync_kind(
    root: &Path,
    auth_file: &Path,
    kind: Kind,
    archive: &mut Posts,
    state: &mut SyncState,
    opts: &SyncOptions,
) -> Result<SyncOutcome> {
    let client = Client::builder().timeout(Duration::from_secs(30)).build()?;
    let auth = refresh_token_if_needed(&client, auth_file, &opts.token_url)?;

    if !auth.has_scope(kind.required_scope()) {
        return Ok(SyncOutcome {
            report: SyncKindReport {
                kind,
                status: "skipped_missing_scope".to_owned(),
                pages_fetched: 0,
                api_posts_read: 0,
                new_posts: 0,
                total_archived: archive.len(),
                stopped_reason: "missing_scope".to_owned(),
                next_token: None,
                note: Some(format!(
                    "OAuth token lacks '{}'; run `twitter-extractor auth --auth-file {}` once to grant it.",
                    kind.required_scope(),
                    auth_file.display()
                )),
            },
            newly_added: Vec::new(),
        });
    }

    let day = current_day_in_tz(&opts.time_zone)?;
    let url = endpoint_for(&opts.api_base, &auth.user_id, kind);
    let known_before: BTreeSet<String> = archive.keys().cloned().collect();

    let mut page_size = if opts.backfill {
        100usize
    } else {
        opts.initial_page_size.clamp(5, 100)
    };
    let mut next_token = if opts.backfill && opts.resume {
        state.for_kind(kind).backfill_next_token.clone()
    } else {
        None
    };

    let mut pages_fetched = 0usize;
    let mut api_posts_read = 0usize;
    let mut newly_added = Vec::new();
    let mut newest_seen_id: Option<String> = None;
    let mut recent_page_posts: Vec<Post> = Vec::new();
    let mut stopped_reason = "exhausted".to_owned();
    let mut note: Option<String> = None;

    while pages_fetched < opts.max_pages && api_posts_read < opts.max_posts {
        let remaining_budget = opts.max_posts - api_posts_read;
        let requested = page_size.min(remaining_budget).clamp(1, 100);
        // X liked_tweets requires max_results >= 5; bookmarks accepts >= 1.
        let requested = if kind == Kind::Likes && requested < 5 {
            if remaining_budget < 5 {
                stopped_reason = "budget_reached".to_owned();
                break;
            }
            5
        } else {
            requested
        };

        let mut query = vec![
            ("max_results".to_owned(), requested.to_string()),
            (
                "tweet.fields".to_owned(),
                "created_at,author_id,entities,note_tweet,public_metrics".to_owned(),
            ),
            ("expansions".to_owned(), "author_id".to_owned()),
            ("user.fields".to_owned(), "username".to_owned()),
        ];
        if let Some(token) = &next_token {
            query.push(("pagination_token".to_owned(), token.clone()));
        }

        let response = client
            .get(&url)
            .bearer_auth(&auth.access_token)
            .query(&query)
            .send()?;
        let status = response.status();
        if status.as_u16() == 429 {
            let reset = response
                .headers()
                .get("x-rate-limit-reset")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            stopped_reason = "rate_limited".to_owned();
            note = Some(match reset {
                Some(ts) => format!(
                    "HTTP 429 rate limited; reset at unix timestamp {ts}. Progress was saved."
                ),
                None => "HTTP 429 rate limited. Progress was saved.".to_owned(),
            });
            break;
        }
        if !status.is_success() {
            let body = response.text().unwrap_or_default();
            return Err(format!("X API GET {url} failed (HTTP {status}): {body}").into());
        }

        let payload: Value = response.json()?;
        pages_fetched += 1;

        let users: BTreeMap<&str, &str> = payload
            .pointer("/includes/users")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|u| Some((u.get("id")?.as_str()?, u.get("username")?.as_str()?)))
            .collect();

        let rows = payload
            .get("data")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        let mut known_on_page = 0usize;
        let mut new_on_page = 0usize;

        for row in rows {
            let post = parse_x_post_row(row, &users, Some(&day))?;
            if newest_seen_id.is_none() {
                newest_seen_id = Some(post.id.clone());
            }
            if pages_fetched == 1 {
                recent_page_posts.push(post.clone());
            }
            let was_known = known_before.contains(&post.id);
            if was_known {
                known_on_page += 1;
            }
            let inserted = merge_post(archive, post.clone());
            if inserted {
                new_on_page += 1;
                newly_added.push(post);
            }
        }
        api_posts_read += rows.len();

        next_token = payload
            .pointer("/meta/next_token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        // Persist archive & cursor after every page so paid reads are never lost on interruption.
        write_archive(root, kind, archive)?;
        {
            let kstate = state.for_kind_mut(kind);
            kstate.last_sync_at = Some(Timestamp::now().to_string());
            kstate.last_day = Some(day.clone());
            if let Some(id) = &newest_seen_id {
                kstate.newest_id = Some(id.clone());
            }
            kstate.total_api_posts_read += rows.len() as u64;
            if opts.backfill {
                kstate.backfill_next_token = next_token.clone();
            }
        }
        save_sync_state(root, state)?;

        if rows.is_empty() || next_token.is_none() {
            stopped_reason = "exhausted".to_owned();
            break;
        }

        if !opts.backfill && known_on_page >= opts.stop_after_known {
            stopped_reason = "hit_known_watermark".to_owned();
            break;
        }

        if !opts.backfill && known_on_page == 0 && new_on_page > 0 {
            page_size = (page_size * 2).min(100);
        }

        if pages_fetched >= opts.max_pages {
            stopped_reason = "max_pages_reached".to_owned();
            break;
        }
        if api_posts_read >= opts.max_posts {
            stopped_reason = "budget_reached".to_owned();
            break;
        }
    }

    if kind == Kind::Likes && opts.write_daily_snapshot && !recent_page_posts.is_empty() {
        write_compat_likes_snapshot(
            root,
            &day,
            &opts.time_zone,
            &auth.user_id,
            &recent_page_posts,
            newly_added.len(),
            next_token.is_some(),
        )?;
    }

    Ok(SyncOutcome {
        report: SyncKindReport {
            kind,
            status: "synced".to_owned(),
            pages_fetched,
            api_posts_read,
            new_posts: newly_added.len(),
            total_archived: archive.len(),
            stopped_reason,
            next_token: if opts.backfill { next_token } else { None },
            note,
        },
        newly_added,
    })
}

fn write_compat_likes_snapshot(
    root: &Path,
    day: &str,
    time_zone: &str,
    user_id: &str,
    posts: &[Post],
    new_count: usize,
    next_page_available: bool,
) -> Result<()> {
    let dir = root.join("x-likes");
    let receipt = json!({
        "day": day,
        "timeZone": time_zone,
        "userId": user_id,
        "fetchedAt": Timestamp::now().to_string(),
        "newCount": new_count,
        "nextPageAvailable": next_page_available,
        "posts": posts,
    });
    let mut data = serde_json::to_vec_pretty(&receipt)?;
    data.push(b'\n');
    let _ = atomic_write_private(&dir.join(format!("{day}.json")), &data)?;
    let _ = atomic_write_private(&dir.join("latest.json"), &data)?;
    Ok(())
}
