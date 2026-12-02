#!/usr/bin/env bash
# Build the release binary, install it behind a stable `current` symlink,
# and configure the systemd user timer.
set -euo pipefail

repo_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
release="$(git -C "$repo_dir" rev-parse --short=12 HEAD)"
install_root="${XDG_DATA_HOME:-$HOME/.local/share}/../lib/twitter-extractor"
install_root="$(realpath -m "$install_root")"
bin_dir="$HOME/.local/bin"
unit_dir="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
schedule="${TWITTER_EXTRACTOR_SCHEDULE:-*-*-* 05:00:00 America/Chicago}"
backup_dir="${TWITTER_EXTRACTOR_BACKUP_DIR:-}"

cargo build --manifest-path "$repo_dir/Cargo.toml" --locked --release
binary="${CARGO_TARGET_DIR:-$repo_dir/target}/release/twitter-extractor"
"$binary" --version

install -d "$install_root/releases/$release" "$bin_dir" "$unit_dir"
install -m 755 "$binary" "$install_root/releases/$release/twitter-extractor"
install -m 755 "$repo_dir/scripts/backup-archives.sh" "$install_root/releases/$release/backup-archives"

ln -s "releases/$release" "$install_root/.current.$$"
mv -Tf "$install_root/.current.$$" "$install_root/current"
ln -sfn "$install_root/current/twitter-extractor" "$bin_dir/twitter-extractor"

# Remove any legacy drop-in overrides so the unit stays self-contained.
rm -rf "$unit_dir/twitter-extractor.service.d" "$unit_dir/twitter-extractor.timer.d"

# Replace symlinked legacy units with clean managed units if needed.
if [[ -L "$unit_dir/twitter-extractor.service" ]]; then
  rm -f "$unit_dir/twitter-extractor.service"
fi
if [[ -L "$unit_dir/twitter-extractor.timer" ]]; then
  rm -f "$unit_dir/twitter-extractor.timer"
fi

cat > "$unit_dir/twitter-extractor.service" <<UNIT
[Unit]
Description=Sync X likes and bookmarks
After=network-online.target
Wants=network-online.target

[Service]
Type=oneshot
ExecStart=$install_root/current/twitter-extractor sync all
ExecStartPost=-$install_root/current/backup-archives "${XDG_DATA_HOME:-$HOME/.local/share}/twitter-extractor" "$backup_dir"
UMask=0077
TimeoutStartSec=2min
Restart=no
UNIT

cat > "$unit_dir/twitter-extractor.timer" <<UNIT
[Unit]
Description=Sync X likes and bookmarks each day

[Timer]
OnCalendar=$schedule
RandomizedDelaySec=2min
Persistent=true

[Install]
WantedBy=timers.target
UNIT

systemctl --user daemon-reload
systemctl --user enable --now twitter-extractor.timer
echo "Installed release $release at $install_root/current/twitter-extractor"
UNIT_STATUS="$(systemctl --user is-enabled twitter-extractor.timer || true)"
echo "Timer status: $UNIT_STATUS"
