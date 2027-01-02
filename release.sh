#!/usr/bin/env bash
# release.sh — bump a plugin version, commit, tag and push, then wait for the
# GitHub Release workflow to finish.
#
# Usage: ./release.sh <plugin> <major|minor|patch>
set -euo pipefail

usage() {
    cat <<'USAGE'
Usage: ./release.sh <plugin> <major|minor|patch>

<plugin> is a member directory from the root tarpi-plugin.toml (for example
tarpi-git-sync), or its plugin id/name.

The script bumps the version in the plugin's Cargo.toml, Cargo.lock,
tarpi-plugin.toml, source VERSION constant and versioned docs, runs the
plugin's tests and release build, commits the bump, creates and pushes the
annotated tag <member-dir>-v<version>, pushes main, and waits for the GitHub
Actions Release workflow to succeed.

Environment:
  GITHUB_REPO              owner/repo override (default: gh repo view)
  RELEASE_TIMEOUT_SECONDS  workflow wait timeout (default: 2700)
USAGE
}

if [[ $# -eq 1 && ( "$1" == "-h" || "$1" == "--help" ) ]]; then
    usage
    exit 0
fi
if [[ $# -ne 2 ]]; then
    usage >&2
    exit 2
fi

PLUGIN_INPUT="$1"
case "$2" in
    major|minor|patch) BUMP="$2" ;;
    *)
        echo "error: expected major, minor or patch (got '$2')" >&2
        usage >&2
        exit 2
        ;;
esac

cd "$(dirname "$0")"
ROOT="$PWD"
REPO="${GITHUB_REPO:-$(gh repo view --json nameWithOwner -q .nameWithOwner 2>/dev/null || true)}"
WORKFLOW="release.yml"
BRANCH="main"
TAG=""
NEW_VERSION=""

log() { printf '==> %s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

command -v git >/dev/null 2>&1 || die "git is required"
command -v gh >/dev/null 2>&1 || die "GitHub CLI (gh) is required"
command -v python3 >/dev/null 2>&1 || die "python3 is required"
command -v cargo >/dev/null 2>&1 || die "cargo is required"
gh auth status >/dev/null 2>&1 || die "gh is not authenticated"
[ -n "$REPO" ] || die "could not determine GitHub repository (set GITHUB_REPO=owner/repo)"

# Resolve the member directory from the root group manifest. Accept an exact
# member path, a unique member directory basename, or the plugin id/name.
MEMBER="$(python3 - "$ROOT" "$PLUGIN_INPUT" <<'PY'
import sys
import tomllib
from pathlib import Path

root = Path(sys.argv[1])
needle = sys.argv[2].strip().strip("/")
manifest = tomllib.loads((root / "tarpi-plugin.toml").read_text())

def fail(message):
    print(f"error: {message}", file=sys.stderr)
    raise SystemExit(1)

if "group" not in manifest:
    fail("root tarpi-plugin.toml has no [group] member list")
paths = manifest["group"].get("paths")
if not isinstance(paths, list) or not paths:
    fail("root tarpi-plugin.toml [group] has no paths")

members = []
for raw in paths:
    norm = str(raw).replace("\\", "/").strip("/")
    member_dir = root / norm
    plugin_manifest = tomllib.loads((member_dir / "tarpi-plugin.toml").read_text())
    plugin = plugin_manifest.get("plugin", {})
    members.append(
        {
            "path": norm,
            "basename": Path(norm).name,
            "id": plugin.get("id", ""),
            "name": plugin.get("name", ""),
        }
    )

matches = []
exact = [m for m in members if m["path"] == needle]
if exact:
    matches = exact
else:
    for key in ("basename", "id", "name"):
        hits = [m for m in members if m[key].lower() == needle.lower()]
        if hits:
            matches = hits
            break

if not matches:
    fail(
        f"unknown plugin `{needle}`; choose one of: "
        + ", ".join(m["path"] for m in members)
    )
if len(matches) > 1:
    fail(
        f"plugin `{needle}` is ambiguous: "
        + ", ".join(m["path"] for m in matches)
    )
print(matches[0]["path"])
PY
)"
[ -n "$MEMBER" ] || die "could not resolve plugin '$PLUGIN_INPUT'"
MEMBER_DIR="$ROOT/$MEMBER"
TAG_PREFIX="${MEMBER//\//-}"
MEMBER_NAME="${MEMBER##*/}"
SCOPE="${MEMBER_NAME#tarpi-}"
[ -f "$MEMBER_DIR/tarpi-plugin.toml" ] || die "missing $MEMBER_DIR/tarpi-plugin.toml"

# The release must start from a clean, up-to-date main branch.
if [ -n "$(git status --porcelain --untracked-files=no)" ]; then
    die "working tree has uncommitted tracked changes; commit or stash them first"
fi
CURRENT_BRANCH="$(git rev-parse --abbrev-ref HEAD)"
if [ "$CURRENT_BRANCH" != "$BRANCH" ]; then
    die "release from branch '$BRANCH' (currently on '$CURRENT_BRANCH')"
fi
log "fetching origin/$BRANCH"
git fetch origin "$BRANCH"
if ! git merge-base --is-ancestor "origin/$BRANCH" HEAD; then
    die "local $BRANCH is behind origin/$BRANCH; pull first"
fi

info="$(python3 - "$MEMBER_DIR" <<'PY'
import sys
import tomllib
from pathlib import Path

member_dir = Path(sys.argv[1])
cargo = tomllib.loads((member_dir / "Cargo.toml").read_text())
manifest = tomllib.loads((member_dir / "tarpi-plugin.toml").read_text())
cargo_version = cargo.get("package", {}).get("version", "")
manifest_version = manifest.get("plugin", {}).get("version", "")
crate = cargo.get("package", {}).get("name", "")
if not crate:
    raise SystemExit("error: Cargo.toml has no [package] name")
if cargo_version != manifest_version:
    raise SystemExit(
        f"error: Cargo.toml version `{cargo_version}` does not match "
        f"tarpi-plugin.toml version `{manifest_version}`"
    )
print(f"{cargo_version} {crate}")
PY
)"
OLD_VERSION="${info%% *}"
CRATE="${info#* }"
[[ "$OLD_VERSION" =~ ^([0-9]+)\.([0-9]+)\.([0-9]+)$ ]] ||
    die "could not parse plugin version '$OLD_VERSION' (expected X.Y.Z)"
MAJOR="${BASH_REMATCH[1]}"
MINOR="${BASH_REMATCH[2]}"
PATCH="${BASH_REMATCH[3]}"
case "$BUMP" in
    major) MAJOR=$((MAJOR + 1)); MINOR=0; PATCH=0 ;;
    minor) MINOR=$((MINOR + 1)); PATCH=0 ;;
    patch) PATCH=$((PATCH + 1)) ;;
esac
NEW_VERSION="${MAJOR}.${MINOR}.${PATCH}"
TAG="${TAG_PREFIX}-v${NEW_VERSION}"

if git rev-parse -q --verify "refs/tags/$TAG" >/dev/null; then
    die "tag $TAG already exists locally"
fi
if [ -n "$(git ls-remote --tags origin "refs/tags/$TAG")" ]; then
    die "tag $TAG already exists on origin"
fi

log "bumping $MEMBER $OLD_VERSION -> $NEW_VERSION ($BUMP)"
python3 - "$ROOT" "$MEMBER" "$CRATE" "$OLD_VERSION" "$NEW_VERSION" <<'PY'
import re
import sys
from pathlib import Path

root = Path(sys.argv[1])
member = sys.argv[2]
crate = sys.argv[3]
old = sys.argv[4]
new = sys.argv[5]
member_dir = root / member
tag_prefix = member.replace("/", "-")


def fail(message):
    print(f"error: {message}", file=sys.stderr)
    raise SystemExit(1)


def write(path, lines):
    path.write_text("".join(lines))


# Cargo.toml: [package] version
cargo_path = member_dir / "Cargo.toml"
lines = cargo_path.read_text().splitlines(keepends=True)
in_package = False
changed = False
for i, line in enumerate(lines):
    stripped = line.strip()
    if stripped == "[package]":
        in_package = True
        continue
    if stripped.startswith("[") and stripped != "[package]":
        in_package = False
    if in_package and not changed and re.match(
        rf'^version\s*=\s*"{re.escape(old)}"\s*$', stripped
    ):
        lines[i] = line.replace(f'"{old}"', f'"{new}"', 1)
        changed = True
if not changed:
    fail(f"could not find [package] version = \"{old}\" in {cargo_path}")
write(cargo_path, lines)

# tarpi-plugin.toml: [plugin] version
manifest_path = member_dir / "tarpi-plugin.toml"
lines = manifest_path.read_text().splitlines(keepends=True)
in_plugin = False
changed = False
for i, line in enumerate(lines):
    stripped = line.strip()
    if stripped == "[plugin]":
        in_plugin = True
        continue
    if stripped.startswith("[") and stripped != "[plugin]":
        in_plugin = False
    if in_plugin and not changed and re.match(
        rf'^version\s*=\s*"{re.escape(old)}"\s*$', stripped
    ):
        lines[i] = line.replace(f'"{old}"', f'"{new}"', 1)
        changed = True
if not changed:
    fail(f"could not find [plugin] version = \"{old}\" in {manifest_path}")
write(manifest_path, lines)

# Cargo.lock: only the root package block for this crate.
lock_path = member_dir / "Cargo.lock"
lines = lock_path.read_text().splitlines(keepends=True)
name = None
changed = False
for i, line in enumerate(lines):
    stripped = line.strip()
    if stripped == "[[package]]":
        name = None
    elif stripped.startswith("name = "):
        name = stripped.split("=", 1)[1].strip().strip('"')
    elif name == crate and not changed and re.match(
        rf'^version\s*=\s*"{re.escape(old)}"\s*$', stripped
    ):
        lines[i] = line.replace(f'"{old}"', f'"{new}"', 1)
        changed = True
if not changed:
    fail(f"could not find package `{crate}` version = \"{old}\" in {lock_path}")
write(lock_path, lines)

# Source VERSION constant (some plugins duplicate the manifest version here).
lib_path = member_dir / "src" / "lib.rs"
if lib_path.is_file():
    text = lib_path.read_text()
    pattern = re.compile(
        rf'^(?P<indent>[ \t]*const VERSION:\s*&\'static str\s*=\s*"){re.escape(old)}(?P<tail>";)[ \t]*$',
        re.MULTILINE,
    )
    updated, count = pattern.subn(
        lambda m: f'{m.group("indent")}{new}{m.group("tail")}', text
    )
    if count:
        lib_path.write_text(updated)

# Versioned references in this plugin's docs.
doc_files = [member_dir / "README.md", member_dir / "AGENTS.md"]
docs_dir = member_dir / "docs"
if docs_dir.is_dir():
    doc_files.extend(sorted(docs_dir.rglob("*.md")))
replacements = [
    (f"{tag_prefix}-v{old}", f"{tag_prefix}-v{new}"),
    (f"{tag_prefix}-{old}", f"{tag_prefix}-{new}"),
    (f"(version {old})", f"(version {new})"),
]


def replace_in_file(path, pairs):
    if not path.is_file():
        return
    text = path.read_text()
    updated = text
    for old_text, new_text in pairs:
        updated = updated.replace(old_text, new_text)
    if updated != text:
        path.write_text(updated)


for path in doc_files:
    replace_in_file(path, replacements)

# Collection-wide examples that name a specific plugin version.
for path in [root / "README.md", root / ".github" / "workflows" / "release.yml"]:
    replace_in_file(path, replacements[:2])
PY

(
    cd "$MEMBER_DIR"
    cargo metadata --locked --no-deps --format-version 1 >/dev/null ||
        die "Cargo.lock does not match Cargo.toml for $MEMBER"
    log "running cargo test for $MEMBER"
    cargo test --locked
    log "running cargo build --release for $MEMBER"
    cargo build --release --locked
)

git add -u -- "$MEMBER" README.md .github/workflows/release.yml
git commit -m "chore(${SCOPE}): bump version to ${NEW_VERSION}"
git tag -a "$TAG" -m "$TAG"
COMMIT="$(git rev-parse HEAD)"
python3 scripts/prebuilt.py validate-tag --root . --tag "$TAG" \
    --source-commit "$COMMIT" >/dev/null ||
    die "tag validation failed for $TAG"

log "pushing $BRANCH and $TAG to origin"
git push origin "$BRANCH"
git push origin "refs/tags/$TAG"

log "waiting for GitHub Actions workflow $WORKFLOW for $COMMIT"
RUN_ID=""
for _ in $(seq 1 60); do
    RUN_ID="$(gh run list --workflow "$WORKFLOW" --event push --commit "$COMMIT" \
        --limit 5 --json databaseId --jq '.[0].databaseId // empty' 2>/dev/null || true)"
    [ -n "$RUN_ID" ] && break
    sleep 5
done
[ -n "$RUN_ID" ] || die "release workflow did not start for $COMMIT"

DEADLINE=$(( $(date +%s) + ${RELEASE_TIMEOUT_SECONDS:-2700} ))
while :; do
    read -r STATUS CONCLUSION <<<"$(gh run view "$RUN_ID" --json status,conclusion \
        --jq '[.status, (.conclusion // "")] | @tsv')"
    if [ "$STATUS" = "completed" ]; then
        if [ "$CONCLUSION" != "success" ]; then
            gh run view "$RUN_ID" || true
            die "release workflow concluded with '$CONCLUSION' (run $RUN_ID)"
        fi
        break
    fi
    if [ "$(date +%s)" -ge "$DEADLINE" ]; then
        die "timed out waiting for release workflow run $RUN_ID (still $STATUS)"
    fi
    printf '    workflow %s: %s\n' "$RUN_ID" "$STATUS"
    sleep 15
done
log "release workflow $RUN_ID succeeded"

log "released $TAG"
printf '    commit: %s\n' "$(git rev-parse --short HEAD)"
printf '    release: https://github.com/%s/releases/tag/%s\n' "$REPO" "$TAG"
