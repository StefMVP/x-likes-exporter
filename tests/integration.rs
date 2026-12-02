use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::Path,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

fn run_cli(root: &Path, args: &[&str]) -> (i32, Value, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_twitter-extractor"))
        .arg("--root")
        .arg(root)
        .args(args)
        .output()
        .expect("spawn twitter-extractor");
    let body = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    (out.status.code().unwrap_or(-1), body, stderr)
}

fn spawn_mock_server<F>(
    max_requests: usize,
    handler: F,
) -> (String, Arc<AtomicUsize>, thread::JoinHandle<Vec<String>>)
where
    F: Fn(&str) -> (u16, Value) + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
    let addr = listener.local_addr().unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let count_clone = Arc::clone(&count);
    let handle = thread::spawn(move || {
        let mut seen_targets = Vec::new();
        for _ in 0..max_requests {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            let _ = reader.read_line(&mut request_line);
            // Drain headers
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
            }
            let target = request_line
                .split_whitespace()
                .nth(1)
                .unwrap_or("/")
                .to_owned();
            seen_targets.push(target.clone());
            count_clone.fetch_add(1, Ordering::SeqCst);
            let (status, body) = handler(&target);
            let body_str = body.to_string();
            let reason = match status {
                200 => "OK",
                429 => "Too Many Requests",
                _ => "Error",
            };
            let resp = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_str}",
                body_str.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
        seen_targets
    });
    (format!("http://{addr}"), count, handle)
}

fn write_auth(path: &Path, scopes: &[&str], expires_at: i64) {
    let payload = json!({
        "clientId": "test-client",
        "clientSecret": "test-secret",
        "userId": "42",
        "username": "sampleuser",
        "accessToken": "valid-access-token",
        "refreshToken": "valid-refresh-token",
        "expiresAt": expires_at,
        "scopes": scopes,
    });
    fs::write(path, payload.to_string()).unwrap();
}

#[test]
fn adaptive_sync_stops_early_on_known_ids_minimizing_reads() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("data");
    let auth = tmp.path().join("x-oauth.json");
    write_auth(
        &auth,
        &["users.read", "tweet.read", "like.read", "offline.access"],
        i64::MAX / 2,
    );

    // Seed archive with IDs 100..=106 already known
    let seed = tmp.path().join("likes-seed.json");
    fs::write(
        &seed,
        json!({
            "day": "2026-04-01",
            "posts": [
                {"id": "106", "text": "known 6"},
                {"id": "105", "text": "known 5"},
                {"id": "104", "text": "known 4"}
            ]
        })
        .to_string(),
    )
    .unwrap();
    let (code, _, _) = run_cli(&root, &["import", "--source", seed.to_str().unwrap()]);
    assert_eq!(code, 0);

    // Mock server returns 2 new + 3 known on page 1, and advertises a next_token that MUST NOT be fetched.
    let (base, req_count, server) = spawn_mock_server(1, |_target| {
        (
            200,
            json!({
                "data": [
                    {"id": "108", "author_id": "7", "text": "brand new 8"},
                    {"id": "107", "author_id": "7", "text": "brand new 7"},
                    {"id": "106", "author_id": "7", "text": "known 6"},
                    {"id": "105", "author_id": "7", "text": "known 5"},
                    {"id": "104", "author_id": "7", "text": "known 4"}
                ],
                "includes": {"users": [{"id": "7", "username": "builder"}]},
                "meta": {"result_count": 5, "next_token": "should-not-be-fetched"}
            }),
        )
    });

    let (code, body, stderr) = run_cli(
        &root,
        &[
            "sync",
            "all",
            "--auth-file",
            auth.to_str().unwrap(),
            "--initial-page-size",
            "5",
            "--stop-after-known",
            "2",
            "--api-base",
            &base,
            "--token-url",
            &format!("{base}/2/oauth2/token"),
        ],
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    let targets = server.join().unwrap();
    assert_eq!(
        req_count.load(Ordering::SeqCst),
        1,
        "must stop after 1 page"
    );
    assert!(targets[0].contains("max_results=5"));

    let likes = &body["results"][0];
    assert_eq!(likes["status"], "synced");
    assert_eq!(likes["pagesFetched"], 1);
    assert_eq!(likes["apiPostsRead"], 5);
    assert_eq!(likes["newPosts"], 2);
    assert_eq!(likes["totalArchived"], 5);
    assert_eq!(likes["stoppedReason"], "hit_known_watermark");

    // Bookmarks should be gracefully skipped since token lacks bookmark.read
    let bookmarks = &body["results"][1];
    assert_eq!(bookmarks["status"], "skipped_missing_scope");

    // Daily compat snapshot should exist
    assert!(root.join("x-likes/latest.json").is_file());
}

#[test]
fn adaptive_sync_doubles_page_size_when_all_posts_are_new_and_respects_budget() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("data");
    let auth = tmp.path().join("x-oauth.json");
    write_auth(
        &auth,
        &[
            "users.read",
            "tweet.read",
            "bookmark.read",
            "offline.access",
        ],
        i64::MAX / 2,
    );

    let (base, req_count, server) = spawn_mock_server(2, |target| {
        if !target.contains("pagination_token=p2") {
            (
                200,
                json!({
                    "data": [
                        {"id": "205", "text": "n5"},
                        {"id": "204", "text": "n4"},
                        {"id": "203", "text": "n3"},
                        {"id": "202", "text": "n2"},
                        {"id": "201", "text": "n1"}
                    ],
                    "meta": {"result_count": 5, "next_token": "p2"}
                }),
            )
        } else {
            (
                200,
                json!({
                    "data": [
                        {"id": "200", "text": "n0"},
                        {"id": "199", "text": "n-1"},
                        {"id": "198", "text": "n-2"},
                        {"id": "197", "text": "n-3"},
                        {"id": "196", "text": "n-4"},
                        {"id": "195", "text": "n-5"},
                        {"id": "194", "text": "n-6"},
                        {"id": "193", "text": "n-7"},
                        {"id": "192", "text": "n-8"},
                        {"id": "191", "text": "n-9"}
                    ],
                    "meta": {"result_count": 10, "next_token": "p3"}
                }),
            )
        }
    });

    let (code, body, stderr) = run_cli(
        &root,
        &[
            "sync",
            "bookmarks",
            "--auth-file",
            auth.to_str().unwrap(),
            "--initial-page-size",
            "5",
            "--max-posts",
            "15",
            "--api-base",
            &base,
            "--token-url",
            &format!("{base}/2/oauth2/token"),
        ],
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    let targets = server.join().unwrap();
    assert_eq!(req_count.load(Ordering::SeqCst), 2);
    assert!(targets[0].contains("max_results=5"));
    assert!(
        targets[1].contains("max_results=10"),
        "page size should double from 5 to 10: {}",
        targets[1]
    );
    assert_eq!(body["results"][0]["apiPostsRead"], 15);
    assert_eq!(body["results"][0]["stoppedReason"], "budget_reached");
}

#[test]
fn backfill_resumes_from_saved_cursor_and_refreshes_expired_token() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("data");
    let auth = tmp.path().join("x-oauth.json");
    // Expired token (expiresAt = 1) forces refresh before API call.
    write_auth(
        &auth,
        &[
            "users.read",
            "tweet.read",
            "bookmark.read",
            "offline.access",
        ],
        1,
    );

    let (base, req_count, server) = spawn_mock_server(3, |target| {
        if target.starts_with("/2/oauth2/token") {
            (
                200,
                json!({
                    "access_token": "refreshed-access",
                    "refresh_token": "refreshed-refresh",
                    "expires_in": 7200,
                    "scope": "users.read tweet.read bookmark.read offline.access"
                }),
            )
        } else if target.contains("pagination_token=cursor-2") {
            (
                200,
                json!({
                    "data": [{"id": "301", "text": "older page"}],
                    "meta": {"result_count": 1}
                }),
            )
        } else {
            (
                200,
                json!({
                    "data": [{"id": "302", "text": "first page"}],
                    "meta": {"result_count": 1, "next_token": "cursor-2"}
                }),
            )
        }
    });

    // Run 1: refresh + page 1 (capped to 1 page)
    let (code, body1, stderr) = run_cli(
        &root,
        &[
            "sync",
            "bookmarks",
            "--auth-file",
            auth.to_str().unwrap(),
            "--backfill",
            "--max-pages",
            "1",
            "--api-base",
            &base,
            "--token-url",
            &format!("{base}/2/oauth2/token"),
        ],
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    assert_eq!(body1["results"][0]["nextToken"], "cursor-2");

    // Run 2: resume from cursor-2 (no refresh needed now!)
    let (code, body2, stderr) = run_cli(
        &root,
        &[
            "sync",
            "bookmarks",
            "--auth-file",
            auth.to_str().unwrap(),
            "--backfill",
            "--resume",
            "--max-pages",
            "1",
            "--api-base",
            &base,
            "--token-url",
            &format!("{base}/2/oauth2/token"),
        ],
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    assert_eq!(body2["results"][0]["totalArchived"], 2);
    assert_eq!(body2["results"][0]["stoppedReason"], "exhausted");

    let targets = server.join().unwrap();
    assert_eq!(req_count.load(Ordering::SeqCst), 3);
    assert!(targets[0].starts_with("/2/oauth2/token"));
    assert!(targets[2].contains("pagination_token=cursor-2"));
}

#[test]
fn imports_archives_vault_seeds_sinks_and_pending_gate() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("data");
    let sources = tmp.path().join("sources");
    let md_out = tmp.path().join("md-out");
    let jsonl_out = tmp.path().join("stream.jsonl");
    let exec_out = tmp.path().join("exec-capture.json");
    fs::create_dir_all(&sources).unwrap();

    fs::write(
        sources.join("like.js"),
        r#"window.YTD.like.part0 = [{"like":{"tweetId":"801","fullText":"Saved example"}}];"#,
    )
    .unwrap();
    fs::write(
        sources.join("seed-bookmarks-1.json"),
        json!({
            "captured_at": "2026-04-05T00:00:00Z",
            "response": {
                "data": [
                    {"id": "801", "author_id": "32", "text": "First"},
                    {"id": "803", "author_id": "32", "text": "Second"}
                ],
                "includes": {"users": [{"id": "32", "username": "example"}]}
            }
        })
        .to_string(),
    )
    .unwrap();
    let malformed = sources.join("bookmarks-broken.json");
    fs::write(&malformed, r#"{"data":[{"id":"999"}, {"id":"bad"}]}"#).unwrap();

    let cfg_path = tmp.path().join("config.toml");
    fs::write(
        &cfg_path,
        format!(
            r#"
[[sinks]]
type = "jsonl"
path = "{}"
kinds = ["bookmarks"]

[[sinks]]
type = "markdown"
dir = "{}"
kinds = ["bookmarks"]
tag = "x-bookmark"

[[sinks]]
type = "exec"
command = ["sh", "-c", "cat > {}"]
kinds = ["bookmarks"]
"#,
            jsonl_out.display(),
            md_out.display(),
            exec_out.display()
        ),
    )
    .unwrap();

    // First import hits malformed file -> exit 1, but valid files still merge & emit to sinks.
    let (code, first, _) = run_cli(
        &root,
        &[
            "--config",
            cfg_path.to_str().unwrap(),
            "import",
            "--source",
            sources.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 1);
    assert_eq!(first["invalid_files"], 1);
    assert_eq!(first["likes"], 1);
    assert_eq!(first["bookmarks"], 2);
    assert!(jsonl_out.is_file());
    assert!(md_out.join("x-bookmarks-801.md").is_file());
    assert!(md_out.join("x-bookmarks-803.md").is_file());
    assert!(exec_out.is_file());

    // Remove malformed file and re-run -> idempotent exit 0.
    fs::remove_file(malformed).unwrap();
    let (code, again, _) = run_cli(&root, &["import", "--source", sources.to_str().unwrap()]);
    assert_eq!(code, 0);
    assert_eq!(again["archives_changed"], false);

    // Pending gate check against vault
    let vault = tmp.path().join("vault");
    fs::create_dir_all(vault.join("Reference")).unwrap();
    fs::write(
        vault.join("Reference/One.md"),
        "---\nsource_url: https://x.com/example/status/801\ntags: [tools, x-bookmark]\n---\n",
    )
    .unwrap();

    let (code, queue, _) = run_cli(&root, &["pending", "--vault", vault.to_str().unwrap()]);
    assert_eq!(code, 0);
    assert_eq!(queue["pending"], 1);
    assert_eq!(queue["posts"][0]["id"], "803");

    let (code, _, _) = run_cli(
        &root,
        &["pending", "--vault", vault.to_str().unwrap(), "--gate"],
    );
    assert_eq!(code, 0);

    // Cover the second bookmark -> gate returns 3
    fs::write(
        vault.join("Reference/Two.md"),
        "---\nsource: https://x.com/example/status/803\ntags: [tools, x-bookmark]\n---\nSee also https://x.com/other/status/999999999\n",
    )
    .unwrap();
    let (code, _, _) = run_cli(
        &root,
        &["pending", "--vault", vault.to_str().unwrap(), "--gate"],
    );
    assert_eq!(code, 3);

    // Regression: seeding --from-vault must only read frontmatter sources (not incidental body links).
    let (code, seeded, _) = run_cli(&root, &["import", "--from-vault", vault.to_str().unwrap()]);
    assert_eq!(code, 0);
    assert_eq!(seeded["bookmarks"], 2);
    let (code, _, _) = run_cli(
        &root,
        &["pending", "--vault", vault.to_str().unwrap(), "--gate"],
    );
    assert_eq!(code, 3);
}
