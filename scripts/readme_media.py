#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["playwright>=1.49"]
# ///
"""Make docs/readme/* from invented sample data and a local fake X API.

Usage: uv run scripts/readme_media.py [--bin PATH]
Needs cargo, jq, Chromium (CHROMIUM, default /usr/bin/chromium), ImageMagick and ffmpeg with libwebp.
The script never calls the real X API: sync goes to a fake server on 127.0.0.1.
"""

import argparse
import base64
import html
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlparse

from playwright.sync_api import sync_playwright

REPO = Path(__file__).resolve().parent.parent
OUT = REPO / "docs" / "readme"
PORT = 8790
USER_ID = "1000000000000000001"
ID = 1990000000000000000

AUTHORS = {
    "11": "example",
    "12": "example_dev",
    "13": "example_ops",
    "14": "sample_lab",
    "15": "sample_notes",
    "16": "demo_studio",
}

LIKES = [  # oldest first: (id offset, author id, text)
    (101, "11", "Write the archive first, then call the API."),
    (102, "14", "A daily cron job that reads 100 posts to find 3 new ones is a budget leak."),
    (103, "12", "JSONL is the best interchange format for small personal data."),
    (104, "16", "Keep secrets in files with mode 0600, not in shell history."),
    (105, "13", "Atomic rename is the cheapest way to never corrupt a file."),
    (106, "15", "Plain Markdown notes outlive every notes app."),
    (107, "11", "A resume cursor turns a failed backfill into a paused one."),
    (108, "14", "DuckDB reads JSONL directly. No import step."),
    (109, "12", "Rate limits are a schedule, not an error."),
    (110, "16", "One static binary and a systemd timer is a full deployment."),
    (111, "13", "Merge by ID. Never delete what you already saved."),
    (112, "15", "Read the newest page, stop when you see what you know."),
]
NEW_LIKES = [
    (113, "11", "Small pages first. Most days only a few posts are new."),
    (114, "14", "Your likes are a reading list. Keep a copy you control."),
    (115, "12", "Exit codes are an API. Use them in your cron gates."),
]
BOOKMARKS = [
    (201, "15", "How to structure a notes vault: Inbox, Ideas, Projects, Reference."),
    (202, "12", "A field guide to OAuth 2.0 PKCE for command-line tools."),
    (203, "16", "Ten small Rust crates that do one thing well."),
    (204, "14", "Measure before you cache: a short checklist."),
    (205, "11", "Design notes: how we keep sync jobs idempotent."),
    (206, "13", "Backups you never restore are not backups."),
    (207, "15", "Weekly review template for saved links."),
    (208, "12", "Reading list: storage engines, from logs to B-trees."),
    (209, "16", "Terminal tools that print JSON compose better."),
]
NEW_BOOKMARKS = [
    (210, "14", "Cost per read: a worked example for API budgets."),
    (211, "11", "Thread: turn saved posts into notes you will read again."),
]


def pid(n):
    return str(ID + n)


def api_row(n, author, text):
    row = {
        "id": pid(n),
        "author_id": author,
        "text": text,
        "created_at": "2026-11-%02dT14:%02d:00.000Z" % (1 + n % 27, n % 60),
        "public_metrics": {"like_count": 40 + n % 90, "retweet_count": n % 17, "reply_count": n % 9},
    }
    if n == 211:
        row["entities"] = {"urls": [{"expanded_url": "https://example.com/notes-guide"}]}
    return row


def users():
    return [{"id": k, "username": v} for k, v in AUTHORS.items()]


class FakeX(BaseHTTPRequestHandler):
    timelines = {
        "liked_tweets": [api_row(*p) for p in reversed(LIKES + NEW_LIKES)],
        "bookmarks": [api_row(*p) for p in reversed(BOOKMARKS + NEW_BOOKMARKS)],
    }
    reads = []

    def do_GET(self):
        url = urlparse(self.path)
        q = parse_qs(url.query)
        name = url.path.rsplit("/", 1)[-1]
        rows = self.timelines.get(name)
        if rows is None or url.path != f"/2/users/{USER_ID}/{name}":
            self.send_error(404)
            return
        start = int(q.get("pagination_token", ["0"])[0])
        size = int(q["max_results"][0])
        page = rows[start : start + size]
        meta = {"result_count": len(page)}
        if start + size < len(rows):
            meta["next_token"] = str(start + size)
        FakeX.reads.append((name, len(page)))
        body = json.dumps({"data": page, "includes": {"users": users()}, "meta": meta}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)


def make_sample_home(home):
    # Official X archive format: data/like.js with status links that have no author.
    likes = [
        {"like": {"tweetId": pid(n), "fullText": text, "expandedUrl": f"https://twitter.com/i/web/status/{pid(n)}"}}
        for n, _, text in reversed(LIKES)
    ]
    write(home / "x-archive/data/like.js", "window.YTD.like.part0 = " + json.dumps(likes, indent=2) + "\n")
    # A saved X API v2 bookmarks page.
    page = {
        "day": "2026-11-28",
        "data": [api_row(*p) for p in reversed(BOOKMARKS)],
        "includes": {"users": users()},
        "meta": {"result_count": len(BOOKMARKS)},
    }
    write(home / "saved-pages/bookmarks-2026-11-28.json", json.dumps(page, indent=2) + "\n")
    # Notes that an earlier export wrote.
    for n, author, text in BOOKMARKS[:3]:
        write(
            home / f"notes/Inbox/x-bookmarks-{pid(n)}.md",
            f"---\nsource_url: https://x.com/{AUTHORS[author]}/status/{pid(n)}\n"
            f"author: {AUTHORS[author]}\ntags: [x-bookmark]\ncreated: 2026-11-28\n---\n\n{text}\n",
        )
    write(home / ".config/twitter-extractor/config.toml", '[[sinks]]\ntype = "jsonl"\npath = "~/x-stream.jsonl"\n')
    auth = {
        "clientId": "sample-client-id",
        "userId": USER_ID,
        "username": "example",
        "accessToken": "sample-access-token",
        "refreshToken": "sample-refresh-token",
        "expiresAt": 4102444800000,
        "scopes": ["users.read", "tweet.read", "like.read", "bookmark.read", "offline.access"],
    }
    write(home / ".config/twitter-extractor/x-oauth.json", json.dumps(auth, indent=2) + "\n")


STEPS = [
    ("import", "twitter-extractor import --source x-archive/data/like.js --source saved-pages | jq"),
    ("sync", f"twitter-extractor sync all --api-base http://127.0.0.1:{PORT} \\\n  | jq '(.results[] | {{kind, pagesFetched, apiPostsRead, newPosts, stoppedReason}}), .sinks'"),
    ("pending", "twitter-extractor pending --vault notes --limit 3 \\\n  | jq '{bookmarks, covered, pending, posts: [.posts[].url]}'"),
    ("export", "twitter-extractor export bookmarks --markdown-dir notes/Inbox"),
    ("note", f"cat notes/Inbox/x-bookmarks-{pid(211)}.md"),
    ("gate", 'twitter-extractor pending --vault notes --gate; echo "exit $?"'),
]
CAPTURES = {  # file name -> steps
    "import": ["import"],
    "sync": ["sync"],
    "pending": ["pending"],
    "notes": ["export", "note", "gate"],
}


def run_steps(binary, home):
    bindir = home.parent / "bin"
    bindir.mkdir()
    (bindir / "twitter-extractor").symlink_to(binary)
    env = {"HOME": str(home), "PATH": f"{bindir}:/usr/local/bin:/usr/bin:/bin", "LANG": "C.UTF-8"}
    out = {}
    for name, cmd in STEPS:
        r = subprocess.run(["bash", "-o", "pipefail", "-c", cmd], cwd=home, env=env, capture_output=True, text=True)
        text = (r.stdout + r.stderr).replace(str(home), "~").rstrip("\n")
        if r.returncode != 0:
            sys.exit(f"step {name} failed ({r.returncode}):\n{text}")
        if any(p in text for p in (str(Path.home()), tempfile.gettempdir())) or re.search(r'[Tt]oken"?: "(?!sample)', text):
            sys.exit(f"step {name} output has a local path or token:\n{text}")
        out[name] = (cmd, text)
        print(f"step {name}: ok", file=sys.stderr)
    return out


THEMES = {
    "light": dict(page="#ffffff", bg="#fbfbfc", bar="#eef0f3", border="#d6d9de", fg="#1f2328", dim="#6e7781",
                  prompt="#0969da", key="#8250df", str="#0a7d33", num="#bc4c00", shadow="rgba(31,35,40,.18)"),
    "dark": dict(page="#0d1117", bg="#0f141a", bar="#1a2028", border="#30363d", fg="#e6edf3", dim="#8b949e",
                 prompt="#58a6ff", key="#d2a8ff", str="#7ee787", num="#ffa657", shadow="rgba(0,0,0,.55)"),
}
MONO = '"JetBrains Mono","JetBrainsMono Nerd Font","DejaVu Sans Mono",ui-monospace,monospace'


def color(line):
    s = html.escape(line, quote=False)
    if not re.match(r"\s*[\[\]{}\"]", line):
        return s
    s = re.sub(r'("(?:[^"\\]|\\.)*")(\s*:)', r'<i class="k">\1</i>\2', s)
    s = re.sub(r'(:\s*|^\s*)("(?:[^"\\]|\\.)*")', r'\1<i class="s">\2</i>', s)
    s = re.sub(r"(:\s*|^\s*|\[)(-?\d+|true|false|null)\b", r'\1<i class="n">\2</i>', s)
    return s


def block(cmd, text):
    lines = [f'<div><b class="p">~ $</b> <b>{html.escape(cmd)}</b></div>']
    lines += [f"<div>{color(line) or '&nbsp;'}</div>" for line in text.split("\n")]
    return "".join(lines)


def css(t, width):
    return f"""
    *{{box-sizing:border-box}} html,body{{margin:0;background:transparent}}
    .pad{{padding:28px 36px 44px;width:{width + 72}px}}
    .win{{background:{t['bg']};border:1px solid {t['border']};border-radius:12px;overflow:hidden;
      box-shadow:0 14px 36px {t['shadow']}}}
    .bar{{height:38px;background:{t['bar']};border-bottom:1px solid {t['border']};display:flex;align-items:center;
      padding:0 14px;gap:8px;position:relative}}
    .dot{{width:12px;height:12px;border-radius:50%}}
    .title{{position:absolute;left:0;right:0;text-align:center;font:500 13px/1 {MONO};color:{t['dim']}}}
    .body{{padding:16px 20px 18px;font:14px/1.55 {MONO};color:{t['fg']};white-space:pre-wrap;word-break:break-all}}
    .body b{{font-weight:600}} .body .p{{color:{t['prompt']}}} .body i{{font-style:normal}}
    .k{{color:{t['key']}}} .s{{color:{t['str']}}} .n{{color:{t['num']}}} .gap{{height:12px}}
    """


def window(t, inner, title="twitter-extractor"):
    dots = "".join(f'<span class="dot" style="background:{c}"></span>' for c in ("#ff5f57", "#febc2e", "#28c840"))
    return f'<div class="win"><div class="bar">{dots}<span class="title">{title}</span></div><div class="body">{inner}</div></div>'


def capture_terminals(page, results, tmp):
    for theme, t in THEMES.items():
        for name, steps in CAPTURES.items():
            inner = '<div class="gap"></div>'.join(block(*results[s]) for s in steps)
            page.set_content(f"<style>{css(t, 860)}</style><div class='pad'>{window(t, inner)}</div>")
            page.locator(".pad").screenshot(path=str(OUT / f"{name}-{theme}.png"), omit_background=True)


def capture_banner(page, results):
    t = THEMES["dark"]
    shot = base64.b64encode((OUT / "sync-dark.png").read_bytes()).decode()
    page.set_viewport_size({"width": 1280, "height": 560})
    page.set_content(f"""<style>
      html,body{{margin:0;background:transparent}}
      .b{{width:1280px;height:560px;border-radius:24px;overflow:hidden;position:relative;
        background:radial-gradient(900px 500px at 85% 20%,#1d2b44 0%,transparent 60%),linear-gradient(160deg,#0b0f15,#111923);
        font-family:system-ui,"Noto Sans","DejaVu Sans",sans-serif;color:{t['fg']}}}
      h1{{position:absolute;left:72px;top:150px;margin:0;font:700 46px/1.05 {MONO};letter-spacing:-1px}}
      p{{position:absolute;left:72px;top:236px;width:440px;margin:0;font-size:25px;line-height:1.4;color:#c9d1d9}}
      .tags{{position:absolute;left:72px;top:372px;font:15px/1.6 {MONO};color:{t['dim']}}}
      img{{position:absolute;left:600px;top:40px;width:660px}}
    </style><div class="b"><h1>x-likes-exporter</h1>
      <p>Keep your X likes and bookmarks in a local archive. Small reads, hard caps.</p>
      <div class="tags">Rust CLI · archive import<br>JSONL, Markdown and exec adapters</div>
      <img src="data:image/png;base64,{shot}"></div>""")
    page.locator(".b").screenshot(path=str(OUT / "banner.png"), omit_background=True)


def capture_demo(page, results, tmp):
    t = THEMES["dark"]
    steps = [results[s] for s in ("import", "sync", "pending", "export", "note", "gate")]
    fps, cps = 20, 70
    timeline, at = [], 0.4
    for cmd, text in steps:
        typed = len(cmd) / cps
        timeline.append({"cmd": cmd, "out": block("", text).split("</div>", 1)[1], "start": at, "typed": at + typed})
        hold = 1.0 + min(text.count("\n"), 20) * 0.06
        at += typed + 0.35 + hold
    total = at + 1.0
    width, height = 1100, 640
    page.set_viewport_size({"width": width, "height": height})
    page.set_content(f"""<style>{css(t, width)}
      html,body{{background:{t['page']}}} .pad{{padding:0;width:{width}px}} .win{{border-radius:0;border:0;box-shadow:none;height:{height}px;display:flex;flex-direction:column}}
      .body{{flex:1;display:flex;flex-direction:column;justify-content:flex-end;overflow:hidden}} .body>*{{flex-shrink:0}}
      .cur{{display:inline-block;width:.6em;background:{t['fg']};color:transparent}}
    </style><div class="pad">{window(t, "")}</div>
    <script>
      const T = {json.dumps(timeline)};
      const esc = s => s.replace(/&/g,"&amp;").replace(/</g,"&lt;");
      function render(now) {{
        let h = "";
        for (const s of T) {{
          if (now < s.start) break;
          const n = Math.min(s.cmd.length, Math.floor((now - s.start) / (s.typed - s.start + 1e-9) * s.cmd.length));
          const done = now >= s.typed + 0.35;
          h += '<div><b class="p">~ $</b> <b>' + esc(s.cmd.slice(0, n)) + '</b>' + (done ? '' : '<span class="cur">_</span>') + '</div>';
          if (done) h += s.out + '<div class="gap"></div>';
        }}
        if (T.every(s => now >= s.typed + 0.35)) h += '<div><b class="p">~ $</b> <span class="cur">_</span></div>';
        document.querySelector(".body").innerHTML = h;
      }}
    </script>""")
    frames = tmp / "frames"
    frames.mkdir()
    for i in range(int(total * fps)):
        page.evaluate(f"render({i / fps})")
        page.screenshot(path=str(frames / f"{i:04d}.png"))
    subprocess.run(["ffmpeg", "-loglevel", "error", "-y", "-framerate", str(fps), "-i", str(frames / "%04d.png"),
                    "-c:v", "libwebp_anim", "-lossless", "1", "-loop", "0", str(OUT / "demo.webp")], check=True)
    print(f"demo: {total:.1f} s", file=sys.stderr)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", help="twitter-extractor binary (default: cargo build --release)")
    args = ap.parse_args()
    if args.bin:
        binary = Path(args.bin).resolve()
    else:
        subprocess.run(["cargo", "build", "--manifest-path", str(REPO / "Cargo.toml"), "--locked", "--release"], check=True)
        binary = Path(os.environ.get("CARGO_TARGET_DIR", REPO / "target")).resolve() / "release/twitter-extractor"
    OUT.mkdir(parents=True, exist_ok=True)

    server = ThreadingHTTPServer(("127.0.0.1", PORT), FakeX)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    tmp = Path(tempfile.mkdtemp(prefix="xle-media-"))
    try:
        home = tmp / "home"
        make_sample_home(home)
        results = run_steps(binary, home)
        print(f"fake X API reads: {FakeX.reads}", file=sys.stderr)
        with sync_playwright() as p:
            browser = p.chromium.launch(executable_path=os.environ.get("CHROMIUM", "/usr/bin/chromium"))
            page = browser.new_page(viewport={"width": 1000, "height": 800}, device_scale_factor=2)
            capture_terminals(page, results, tmp)
            capture_banner(page, results)
            demo = browser.new_page(device_scale_factor=1)
            capture_demo(demo, results, tmp)
            browser.close()
    finally:
        server.shutdown()
        shutil.rmtree(tmp, ignore_errors=True)
    for f in sorted(OUT.iterdir()):
        print(f"{f.relative_to(REPO)}  {f.stat().st_size // 1024} KB", file=sys.stderr)


if __name__ == "__main__":
    main()
