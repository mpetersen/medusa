#!/usr/bin/env bash
# Bumps the version in Cargo.toml, commits, tags vX.Y.Z and pushes.
# Pushing the tag triggers .github/workflows/release.yml.
#
# Usage: scripts/release.sh [patch|minor|major|X.Y.Z]
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"

die() { echo "error: $*" >&2; exit 1; }
ask() { local reply; read -r -p "$1 [y/N] " reply; [[ $reply =~ ^[Yy]$ ]]; }

# --- Preconditions -----------------------------------------------------------
branch="$(git symbolic-ref --short HEAD)"
[[ $branch == main ]] || die "releases are made from main (current branch: $branch)"
[[ -z "$(git status --porcelain --untracked-files=no)" ]] || die "working tree has uncommitted changes"
git fetch --quiet --tags origin
[[ "$(git rev-parse HEAD)" == "$(git rev-parse origin/main)" ]] ||
  die "main is not in sync with origin/main (pull or push first)"

# --- Choose the version ------------------------------------------------------
current="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
[[ $current =~ ^([0-9]+)\.([0-9]+)\.([0-9]+)$ ]] || die "cannot parse version $current in Cargo.toml"
major="${BASH_REMATCH[1]}" minor="${BASH_REMATCH[2]}" patch="${BASH_REMATCH[3]}"

bump() {
  case "$1" in
    patch) echo "$major.$minor.$((patch + 1))" ;;
    minor) echo "$major.$((minor + 1)).0" ;;
    major) echo "$((major + 1)).0.0" ;;
    *) echo "$1" ;;
  esac
}

choice="${1:-}"
if [[ -z $choice ]]; then
  echo "Current version: $current"
  git rev-parse -q --verify "refs/tags/v$current" >/dev/null || echo "  (v$current is not tagged yet: enter $current to release it as is)"
  echo "  patch -> $(bump patch)"
  echo "  minor -> $(bump minor)"
  echo "  major -> $(bump major)"
  read -r -p "New version (patch/minor/major/X.Y.Z) [patch]: " choice
  choice="${choice:-patch}"
fi
version="$(bump "$choice")"
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "invalid version $version"
tag="v$version"
git rev-parse -q --verify "refs/tags/$tag" >/dev/null && die "tag $tag already exists"

# --- Bump, check, commit -----------------------------------------------------
if [[ $version != "$current" ]]; then
  # Only the first `version = ` line, i.e. the one in [package].
  awk -v v="$version" '!done && /^version = "/ { $0 = "version = \"" v "\""; done = 1 } 1' Cargo.toml >Cargo.toml.tmp
  mv Cargo.toml.tmp Cargo.toml
fi

echo "Running checks…"
cargo fmt --check
cargo clippy --all-targets -- -D warnings # also updates Cargo.lock
cargo test --quiet
cargo build --release --locked --quiet

if [[ -n "$(git status --porcelain --untracked-files=no)" ]]; then
  git --no-pager diff --stat
  ask "Commit version bump to $version?" ||
    die "aborted; the version bump is left uncommitted in Cargo.toml and Cargo.lock"
  git commit --quiet -am "Release $tag"
fi

# --- Tag and push ------------------------------------------------------------
ask "Create tag $tag and push main + $tag to origin (publishes the release)?" || {
  echo "Not pushed. The release commit (if any) stays local; undo with: git reset --hard origin/main"
  exit 1
}
git tag -a "$tag" -m "Medusa $version"
git push --atomic origin main "$tag"

url="$(git remote get-url origin | sed -E 's#^git@github.com:#https://github.com/#; s#\.git$##')"
echo "Pushed $tag. Follow the build at $url/actions"
