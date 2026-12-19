#!/usr/bin/env bash
# Medusa installer.
#
#   curl -fsSL https://raw.githubusercontent.com/mpetersen/medusa/main/install.sh | bash
#
# Environment variables:
#   MEDUSA_VERSION  release tag to install, e.g. v0.1.0 (default: latest)
#   MEDUSA_HOME     install location (default: ~/.medusa)
#   MEDUSA_DOWNLOAD_URL  base URL to download release assets from (mirrors, testing)
set -euo pipefail

REPO="mpetersen/medusa"
MEDUSA_HOME="${MEDUSA_HOME:-$HOME/.medusa}"
VERSION="${MEDUSA_VERSION:-latest}"

say() { printf '\033[1;32m==>\033[0m %s\n' "$*"; }
die() { printf '\033[1;31merror:\033[0m %s\n' "$*" >&2; exit 1; }

case "$(uname -s)" in
  Linux) os="unknown-linux-musl" ;;
  Darwin) os="apple-darwin" ;;
  *) die "unsupported operating system: $(uname -s) (Linux and macOS are supported)" ;;
esac
case "$(uname -m)" in
  x86_64 | amd64) arch="x86_64" ;;
  aarch64 | arm64) arch="aarch64" ;;
  *) die "unsupported CPU architecture: $(uname -m)" ;;
esac
target="${arch}-${os}"
asset="medusa-${target}.tar.gz"

if [ -n "${MEDUSA_DOWNLOAD_URL:-}" ]; then
  base="${MEDUSA_DOWNLOAD_URL%/}"
elif [ "$VERSION" = "latest" ]; then
  base="https://github.com/${REPO}/releases/latest/download"
else
  base="https://github.com/${REPO}/releases/download/${VERSION}"
fi

command -v curl >/dev/null || die "curl is required"
command -v tar >/dev/null || die "tar is required"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

say "Downloading Medusa ${VERSION} for ${target}"
curl -fsSL "${base}/${asset}" -o "${tmp}/${asset}" || die "download failed: ${base}/${asset}"
curl -fsSL "${base}/${asset}.sha256" -o "${tmp}/${asset}.sha256" || die "checksum download failed"

expected="$(awk '{print $1}' "${tmp}/${asset}.sha256")"
if command -v sha256sum >/dev/null; then
  actual="$(sha256sum "${tmp}/${asset}" | awk '{print $1}')"
else
  actual="$(shasum -a 256 "${tmp}/${asset}" | awk '{print $1}')"
fi
[ -n "$expected" ] && [ "$expected" = "$actual" ] || die "checksum mismatch for ${asset}"

mkdir -p "${tmp}/extract"
tar -xzf "${tmp}/${asset}" -C "${tmp}/extract"
[ -f "${tmp}/extract/medusa" ] || die "archive does not contain the medusa binary"

say "Installing to ${MEDUSA_HOME}"
mkdir -p "${MEDUSA_HOME}/bin"
install -m 0755 "${tmp}/extract/medusa" "${MEDUSA_HOME}/bin/medusa.new"
mv -f "${MEDUSA_HOME}/bin/medusa.new" "${MEDUSA_HOME}/bin/medusa"

MEDUSA_HOME="${MEDUSA_HOME}" "${MEDUSA_HOME}/bin/medusa" install

case ":${PATH}:" in
  *":${HOME}/.local/bin:"* | *":${MEDUSA_HOME}/bin:"*) ;;
  *) say "Add ~/.local/bin to your PATH to use the 'medusa' command in new shells." ;;
esac
say "Done. Open the URL above in your browser to finish the setup."
