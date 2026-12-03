#!/bin/sh
set -eu

if [ "$#" -lt 1 ] || [ "$#" -gt 2 ]; then
  printf 'Usage: %s <major|minor|patch|X.Y.Z> [--tag]\n' "$0" >&2
  exit 2
fi

BUMP="$1"
CREATE_TAG="${2:-}"
if [ -n "$CREATE_TAG" ] && [ "$CREATE_TAG" != "--tag" ]; then
  printf 'Unknown option: %s\n' "$CREATE_TAG" >&2
  exit 2
fi

SCRIPT_DIR="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
ROOT_DIR="$(dirname -- "$SCRIPT_DIR")"
cd "$ROOT_DIR"

CURRENT_VERSION="$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n 1)"
if [ -z "$CURRENT_VERSION" ]; then
  printf 'Failed to read current version from Cargo.toml\n' >&2
  exit 1
fi

IFS=. read -r MAJOR MINOR PATCH <<EOF
$CURRENT_VERSION
EOF

case "$BUMP" in
  major)
    MAJOR=$((MAJOR + 1))
    MINOR=0
    PATCH=0
    NEW_VERSION="$MAJOR.$MINOR.$PATCH"
    ;;
  minor)
    MINOR=$((MINOR + 1))
    PATCH=0
    NEW_VERSION="$MAJOR.$MINOR.$PATCH"
    ;;
  patch)
    PATCH=$((PATCH + 1))
    NEW_VERSION="$MAJOR.$MINOR.$PATCH"
    ;;
  *)
    if printf '%s' "$BUMP" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$'; then
      NEW_VERSION="$BUMP"
    else
      printf 'Invalid version or bump keyword: %s\n' "$BUMP" >&2
      exit 2
    fi
    ;;
esac

if [ "$NEW_VERSION" = "$CURRENT_VERSION" ]; then
  printf 'Version is already %s\n' "$NEW_VERSION" >&2
  exit 1
fi

TODAY="$(date +%Y-%m-%d)"

python3 - "$CURRENT_VERSION" "$NEW_VERSION" "$TODAY" <<'PY'
import json
import pathlib
import re
import sys

old_ver, new_ver, today = sys.argv[1], sys.argv[2], sys.argv[3]

cargo_path = pathlib.Path("Cargo.toml")
cargo_text = cargo_path.read_text(encoding="utf-8")
updated_cargo, count = re.subn(
    r'^version = "' + re.escape(old_ver) + r'"',
    f'version = "{new_ver}"',
    cargo_text,
    count=1,
    flags=re.MULTILINE,
)
if count != 1:
    raise SystemExit("Could not update version in Cargo.toml")
cargo_path.write_text(updated_cargo, encoding="utf-8")

plugin_path = pathlib.Path("plugin.json")
plugin_data = json.loads(plugin_path.read_text(encoding="utf-8"))
plugin_data["version"] = new_ver
plugin_path.write_text(json.dumps(plugin_data, indent=2) + "\n", encoding="utf-8")

changelog_path = pathlib.Path("CHANGELOG.md")
changelog_text = changelog_path.read_text(encoding="utf-8")
marker = f"## [{old_ver}]"
entry = f"## [{new_ver}] - {today}\n\n### Changed\n- Version bump to {new_ver}.\n\n"
if marker in changelog_text:
    changelog_text = changelog_text.replace(marker, entry + marker, 1)
else:
    changelog_text = changelog_text.rstrip() + "\n\n" + entry
changelog_path.write_text(changelog_text, encoding="utf-8")
PY

cargo test --test version_sync

printf 'Updated version: %s -> %s\n' "$CURRENT_VERSION" "$NEW_VERSION"

if [ "$CREATE_TAG" = "--tag" ]; then
  git tag -a "v$NEW_VERSION" -m "Release v$NEW_VERSION"
  printf 'Created annotated tag v%s\n' "$NEW_VERSION"
fi
