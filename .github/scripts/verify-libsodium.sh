#!/usr/bin/env bash
# Checks that crates/duydas-sys/vendor/libsodium is a part of libsodium as its author released it
# (ADR 0068).
#
# With --offline, as every CI run does: the vendored files must match the SHA-256 manifest next
# to them, file for file. Without it, as the weekly check does: the release's SHA-256 must be the
# one recorded here, and it must have each file of the manifest as it is there. Run from the
# repository's root.
set -euo pipefail

version=1.0.22
sha256=adbdd8f16149e81ac6078a03aca6fc03b592b89ef7b5ed83841c086191be3349
vendor=crates/duydas-sys/vendor/libsodium
manifest=crates/duydas-sys/vendor/libsodium.sha256

# Every file under a directory, sorted, with its SHA-256: the manifest's format.
# sha256sum marks files read in binary mode with '*' on some systems; the manifest has none.
hashes() (
  cd "$1"
  find . -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum | sed 's/^\([0-9a-f]*\) [ *]/\1  /'
)

# A link would not be in the manifest, but the compiler would follow it.
links=$(find "$vendor" ! -type f ! -type d)
[ -z "$links" ] || { echo "$vendor has what is neither a file nor a folder: $links" >&2; exit 1; }
diff "$manifest" <(hashes "$vendor") ||
  { echo "$vendor does not match $manifest" >&2; exit 1; }
if [ "${1:-}" = --offline ]; then
  echo "$vendor matches $manifest"
  exit 0
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
curl --fail --silent --show-error --location --retry 5 --retry-all-errors --max-time 900 \
  -o "$work/libsodium.tar.gz" \
  "https://github.com/jedisct1/libsodium/releases/download/$version-RELEASE/libsodium-$version.tar.gz"
echo "$sha256  $work/libsodium.tar.gz" | sha256sum --check --strict -
tar -xzf "$work/libsodium.tar.gz" -C "$work"
manifest=$(realpath "$manifest")
(cd "$work/libsodium-$version" && sha256sum --check --strict --quiet "$manifest") ||
  { echo "$manifest does not match libsodium $version as released" >&2; exit 1; }
echo "$vendor and its manifest are from libsodium $version as released"
