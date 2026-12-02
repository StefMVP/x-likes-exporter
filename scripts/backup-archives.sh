#!/usr/bin/env bash
# Copy merged archives and daily snapshots to a separate backup mount.
set -euo pipefail

source_dir="${1:-${XDG_DATA_HOME:-$HOME/.local/share}/twitter-extractor}"
destination="${2:-${TWITTER_EXTRACTOR_BACKUP_DIR:-}}"

if [[ -z "$destination" ]]; then
  exit 0
fi

if [[ ! -d "$source_dir" ]]; then
  echo "Source directory not found: $source_dir" >&2
  exit 66
fi

parent_mount="$(dirname "$destination")"
if [[ ! -d "$parent_mount" ]]; then
  echo "Backup skipped: parent path not present ($parent_mount)"
  exit 0
fi

source_dev="$(stat -c %d "$source_dir")"
dest_dev="$(stat -c %d "$parent_mount")"
if [[ "$source_dev" == "$dest_dev" ]]; then
  echo "Backup skipped: $destination is on the same filesystem as $source_dir"
  exit 0
fi

umask 077
mkdir -p "$destination/merged"
for kind in likes bookmarks; do
  folder="x-$kind-archive"
  if [[ -f "$source_dir/$folder/imported.json" ]]; then
    install -d "$destination/merged/$folder"
    rsync -a "$source_dir/$folder/imported.json" "$destination/merged/$folder/"
  fi
done

if [[ -d "$source_dir/x-likes" ]]; then
  rsync -a "$source_dir/x-likes/" "$destination/"
fi
