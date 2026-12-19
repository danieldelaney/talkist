#!/usr/bin/env bash
# Update or verify the Talkist version across all packaging and build files.
# Usage:
#   scripts/bump-version.sh 1.2.3
#   scripts/bump-version.sh --check
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"

extract_versions() {
  python3 - "$root" <<'PY'
import pathlib, re, sys

root = pathlib.Path(sys.argv[1])
checks = [
    ("linux/Cargo.toml", r'^version\s*=\s*"([^"]+)"', re.M),
    ("linux/Cargo.lock", r'name = "talkist"\nversion = "([^"]+)"', 0),
    ("packaging/debroot/DEBIAN/control", r'^Version:\s*(\S+)', re.M),
    ("packaging/talkist.spec", r'^Version:\s*(\S+)', re.M),
    ("packaging/flatpak/com.talkist.app.metainfo.xml", r'<release version="([^"]+)"', 0),
    ("macos/project.yml", r'MARKETING_VERSION:\s*"([^"]+)"', 0),
    ("macos/scripts/build.sh", r'VERSION="\$\{VERSION:-([^}]+)\}"', 0),
]
versions = {}
for rel, pat, flags in checks:
    text = (root / rel).read_text()
    m = re.search(pat, text, flags)
    if not m:
        print(f"error: could not locate version in {rel}", file=sys.stderr)
        sys.exit(1)
    versions[rel] = m.group(1)

unique = set(versions.values())
for rel, ver in versions.items():
    print(f"  {ver:10s} {rel}")
if len(unique) != 1:
    print("error: version mismatch across files", file=sys.stderr)
    sys.exit(1)
PY
}

if [ "${1:-}" = "--check" ]; then
  extract_versions
  exit 0
fi

new_version="${1:-}"
if ! printf '%s' "$new_version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$'; then
  echo "Usage: $0 <X.Y.Z> | --check" >&2
  exit 2
fi

today="$(date +%Y-%m-%d)"

python3 - "$root" "$new_version" "$today" <<'PY'
import pathlib, re, sys

root = pathlib.Path(sys.argv[1])
ver = sys.argv[2]
today = sys.argv[3]

def replace_once(rel, pat, repl, flags=0):
    p = root / rel
    text = p.read_text()
    updated, n = re.subn(pat, repl, text, count=1, flags=flags)
    if n != 1:
        raise SystemExit(f"failed to update version in {rel}")
    p.write_text(updated)

replace_once("linux/Cargo.toml", r'^(version\s*=\s*)"[^"]+"', rf'\g<1>"{ver}"', re.M)
replace_once("linux/Cargo.lock", r'(name = "talkist"\nversion = )"[^"]+"', rf'\g<1>"{ver}"')
replace_once("packaging/debroot/DEBIAN/control", r'^(Version:\s*)\S+', rf'\g<1>{ver}', re.M)
replace_once("packaging/talkist.spec", r'^(Version:\s*)\S+', rf'\g<1>{ver}', re.M)
replace_once("macos/project.yml", r'(MARKETING_VERSION:\s*)"[^"]+"', rf'\g<1>"{ver}"')
replace_once("macos/scripts/build.sh", r'(VERSION="\$\{VERSION:-)[^}]+(\}")', rf'\g<1>{ver}\g<2>')

meta = root / "packaging/flatpak/com.talkist.app.metainfo.xml"
text = meta.read_text()
entry = f'    <release version="{ver}" date="{today}" />'
if f'version="{ver}"' not in text:
    updated, n = re.subn(r'(<releases>\n)', rf'\1{entry}\n', text, count=1)
    if n != 1:
        raise SystemExit("failed to insert release entry in com.talkist.app.metainfo.xml")
    meta.write_text(updated)
PY

echo "Bumped Talkist to $new_version:"
extract_versions
