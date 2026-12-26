#!/bin/sh
# Installs the latest Basamento release for this user, without administrator rights:
#
#   curl -fsSL https://github.com/UniverLab/basamento/releases/latest/download/install.sh | sh
#
# The archive is checked against SHA256SUMS.txt of the same release. A missing entry or a
# checksum that does not match stops the install before anything is written.
#
# Environment:
#   BASAMENTO_INSTALL_DIR  where the binary goes (default: $HOME/.local/bin)
#   BASAMENTO_RELEASE_BASE the releases URL (default: GitHub's; a test points it elsewhere)
set -eu

base=${BASAMENTO_RELEASE_BASE:-https://github.com/UniverLab/basamento/releases}
dest=${BASAMENTO_INSTALL_DIR:-$HOME/.local/bin}

die() {
  printf 'install: %s\n' "$1" >&2
  exit 1
}

# target: the release target of this machine, one of the four the release publishes.
target() {
  case "$(uname -s)/$(uname -m)" in
    Linux/x86_64) echo x86_64-unknown-linux-gnu ;;
    Linux/aarch64 | Linux/arm64) echo aarch64-unknown-linux-gnu ;;
    Darwin/arm64) echo aarch64-apple-darwin ;;
    *) die "no Basamento release for $(uname -s) $(uname -m)" ;;
  esac
}

# sha256 <file>: the SHA-256 of a file, as hex.
sha256() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{ print $1 }'
  else
    shasum -a 256 "$1" | awk '{ print $1 }'
  fi
}

# latest_tag: the tag GitHub redirects the latest release to, e.g. v0.1.0.
latest_tag() {
  url=$(curl -fsSLo /dev/null -w '%{url_effective}' "$base/latest") || die "cannot reach $base"
  tag=${url##*/}
  case "$tag" in
    v[0-9]*.[0-9]*.[0-9]*) echo "$tag" ;;
    *) die "no published release found at $base" ;;
  esac
}

# expected_sum <sums file> <name>: the one checksum listed for <name>, or nothing.
expected_sum() {
  awk -v f="$2" '$2 == f || $2 == "*" f { print $1; n++ } END { if (n != 1) exit 1 }' "$1"
}

main() {
  need curl
  need tar
  tgt=$(target)
  tag=$(latest_tag)
  version=${tag#v}
  name="basamento-${tag}-${tgt}.tar.gz"
  url="$base/download/$tag"

  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT
  printf 'Installing Basamento %s for %s\n' "$version" "$tgt"
  curl -fsSL -o "$work/$name" "$url/$name" || die "cannot download $name"
  curl -fsSL -o "$work/SHA256SUMS.txt" "$url/SHA256SUMS.txt" || die "cannot download SHA256SUMS.txt"

  want=$(expected_sum "$work/SHA256SUMS.txt" "$name") || die "SHA256SUMS.txt has no single entry for $name; nothing installed"
  got=$(sha256 "$work/$name")
  [ "$got" = "$want" ] || die "checksum mismatch for $name (expected $want, got $got); nothing installed"

  mkdir "$work/unpacked"
  tar -xzf "$work/$name" -C "$work/unpacked"
  bin=$(find "$work/unpacked" -type f -name basamento)
  [ -n "$bin" ] && [ "$(printf '%s\n' "$bin" | wc -l)" -eq 1 ] || die "the archive does not hold exactly one basamento binary"

  mkdir -p "$dest"
  install -m 755 "$bin" "$dest/basamento"
  printf 'Installed %s to %s\n' "$version" "$dest/basamento"
  case ":$PATH:" in
    *":$dest:"*) ;;
    *) printf 'Add %s to your PATH to run basamento from any folder.\n' "$dest" ;;
  esac
}

need() {
  command -v "$1" >/dev/null 2>&1 || die "$1 is required"
}

main "$@"
