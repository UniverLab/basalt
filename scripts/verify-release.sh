#!/usr/bin/env bash
# Proves a release binary on a clean system: create a collection, fill it, search it by words.
set -euo pipefail
bin="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
# A bare container has no certificates, and the first sync downloads the model over HTTPS.
if command -v apt-get >/dev/null && [ ! -e /etc/ssl/certs/ca-certificates.crt ]; then
  apt-get update -qq && apt-get install -y -qq ca-certificates >/dev/null
fi
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
export BASAMENTO_HOME="$work/home"
mkdir "$work/notes"
printf '# Workshop\n\nThe lathe is oiled every Monday.\n' > "$work/notes/shop.md"
cd "$work/notes"
"$bin" init
"$bin" sync
"$bin" query lathe --mode words | tee "$work/found.txt"
grep -q 'shop.md' "$work/found.txt"
