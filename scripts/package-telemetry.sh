#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

revision=$(git rev-parse --verify "${1:-HEAD}^{commit}")
bundle="youdo-telemetry-$revision.tgz"
staged=$(mktemp -d)
trap 'rm -rf "$staged"' EXIT
git archive "$revision:deploy/vm" docker-compose.yml telemetry .env.example Caddyfile README.md |
  tar -xf - -C "$staged"
telemetry_compose_checksum=$(shasum -a 256 "$staged/telemetry/compose.yaml" | awk '{print $1}')
printf 'revision=%s\nimage=ghcr.io/brporter/youdo:%s\ntelemetry_compose_sha256=%s\n' \
  "$revision" "$revision" "$telemetry_compose_checksum" > "$staged/release.txt"
(
  cd "$staged"
  find . -type f ! -name SHA256SUMS -exec shasum -a 256 {} + | LC_ALL=C sort > SHA256SUMS
)
python3 - "$staged" "$bundle" "$(git show -s --format=%ct "$revision")" <<'PYTHON'
import gzip
import pathlib
import sys
import tarfile

folder, archive, timestamp = sys.argv[1:]
folder = pathlib.Path(folder)
timestamp = int(timestamp)

def normalize(member):
    member.mtime = timestamp
    member.uid = member.gid = 0
    member.uname = member.gname = ""
    return member

with open(archive, "wb") as target, gzip.GzipFile(filename="", mode="wb", fileobj=target, mtime=timestamp) as compressed:
    with tarfile.open(fileobj=compressed, mode="w") as bundle:
        for path in sorted(folder.rglob("*")):
            bundle.add(path, arcname=path.relative_to(folder), recursive=False, filter=normalize)
PYTHON
shasum -a 256 "$bundle" > "$bundle.sha256"
