#!/usr/bin/env bash
# Checks that crates/duydas-sys/vendor/mbedtls is Mbed TLS as Trusted Firmware released it
# (ADR 0049).
#
# With --offline, as every CI run does: the vendored files must match the SHA-256 manifest next
# to them, file for file. Without it, as the weekly check does: the release's SHA-256 must be the
# one recorded here, and the release's files, with only the parts listed below kept, must match
# the manifest too. Run from the repository's root.
set -euo pipefail

version=4.1.2
sha256=392215e5e4846df04e2f4c4516079303bd73edde837d8f3e68fb4d4d7ddf0126
vendor=crates/duydas-sys/vendor/mbedtls
manifest=crates/duydas-sys/vendor/mbedtls.sha256

# What is vendored: the library's sources and headers, TF-PSA-Crypto's, and the licenses. Left
# out: the tests, the example programs, the documentation, the build systems' and code
# generators' files outside the source directories, and the test framework.
kept=(LICENSE README.md SECURITY.md ChangeLog include library
  tf-psa-crypto/LICENSE tf-psa-crypto/include tf-psa-crypto/core tf-psa-crypto/dispatch
  tf-psa-crypto/extras tf-psa-crypto/platform tf-psa-crypto/utilities
  tf-psa-crypto/drivers/builtin tf-psa-crypto/drivers/everest tf-psa-crypto/drivers/p256-m)

# Every file under a directory, sorted, with its SHA-256: the manifest's format.
# sha256sum marks files read in binary mode with '*' on some systems; the manifest has none.
hashes() (
  cd "$1"
  find . -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum | sed 's/^\([0-9a-f]*\) [ *]/\1  /'
)

grep -q "^#define MBEDTLS_VERSION_STRING  *\"${version//./\\.}\"" "$vendor/include/mbedtls/build_info.h" ||
  { echo "$vendor is not Mbed TLS $version; update this script with the vendored release" >&2; exit 1; }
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
  -o "$work/mbedtls.tar.bz2" \
  "https://github.com/Mbed-TLS/mbedtls/releases/download/mbedtls-$version/mbedtls-$version.tar.bz2"
echo "$sha256  $work/mbedtls.tar.bz2" | sha256sum --check --strict -
tar -xjf "$work/mbedtls.tar.bz2" -C "$work"

mkdir "$work/expected"
for path in "${kept[@]}"; do
  mkdir -p "$(dirname "$work/expected/$path")"
  cp -R "$work/mbedtls-$version/$path" "$work/expected/$path"
done
diff "$manifest" <(hashes "$work/expected") ||
  { echo "$manifest does not match Mbed TLS $version as released" >&2; exit 1; }
echo "$vendor and $manifest are Mbed TLS $version as released"
