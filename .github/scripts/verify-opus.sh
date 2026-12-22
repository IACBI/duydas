#!/usr/bin/env bash
# Checks that crates/duydas-sys/vendor/opus is libopus as xiph.org released it (ADR 0045).
#
# With --offline, as every CI run does: the vendored files must match the SHA-256 manifest next
# to them, file for file. Without it, as the weekly check does: the release's SHA-256 must be the
# one recorded here, and the release's files, with only the parts listed below left out, must
# match the manifest too. Run from the repository's root.
set -euo pipefail

version=1.6.1
sha256=6ffcb593207be92584df15b32466ed64bbec99109f007c82205f0194572411a1
vendor=crates/duydas-sys/vendor/opus
manifest=crates/duydas-sys/vendor/opus.sha256

# What is vendored, and what of it is left out: the tests, the demo programs, and dnn/, which
# only the optional deep-learning features (DRED, deep PLC, OSCE) build from.
kept=(AUTHORS COPYING README package_version celt_sources.mk silk_sources.mk opus_sources.mk
  include celt silk src)
left_out=(celt/tests silk/tests src/opus_demo.c src/opus_compare.c src/repacketizer_demo.c
  src/qext_compare.c)

# Every file under a directory, sorted, with its SHA-256: the manifest's format.
# sha256sum marks files read in binary mode with '*' on some systems; the manifest has none.
hashes() (
  cd "$1"
  find . -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum | sed 's/^\([0-9a-f]*\) [ *]/\1  /'
)

grep -qx "PACKAGE_VERSION=\"$version\"" "$vendor/package_version" ||
  { echo "$vendor/package_version is not $version; update this script with the vendored release" >&2; exit 1; }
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
  -o "$work/opus.tar.gz" "https://downloads.xiph.org/releases/opus/opus-$version.tar.gz"
echo "$sha256  $work/opus.tar.gz" | sha256sum --check --strict -
tar -xzf "$work/opus.tar.gz" -C "$work"

mkdir "$work/expected"
for path in "${kept[@]}"; do
  cp -R "$work/opus-$version/$path" "$work/expected/$path"
done
for path in "${left_out[@]}"; do
  rm -rf "${work:?}/expected/$path"
done
diff "$manifest" <(hashes "$work/expected") ||
  { echo "$manifest does not match libopus $version as released" >&2; exit 1; }
echo "$vendor and $manifest are libopus $version as released"
