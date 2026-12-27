#!/usr/bin/env bash
# Installs BlackHole 2ch and 16ch on a macOS runner, which has no sound card: virtual devices
# that record what is played into them, so the audio tests run real CoreAudio streams. With two,
# a test can move the default from one to the other. The packages must match known hashes.
set -euo pipefail

install() {
  local package="$RUNNER_TEMP/$1"
  # The runner sometimes does not find the host for a while. curl waits twice as long each time.
  curl -fsSL --retry 7 --retry-connrefused --connect-timeout 20 \
    -o "$package" "https://existential.audio/downloads/$1"
  if ! echo "$2  $package" | shasum -a 256 -c -; then
    echo "$1 changed upstream; check it and update the hash" >&2
    exit 1
  fi
  sudo installer -pkg "$package" -target /
}

install BlackHole2ch-0.7.1.pkg 57b540f27a3e29c37e310e01bee0fdfab76733087e47f997ef9dccf851400dcf
install BlackHole16ch-0.7.1.pkg 57254e2f76cd40db7f3f715238b1a2cb2bd08819d38abf4087f2944f71a3641a
# The audio service loads drivers as it starts.
sudo launchctl kickstart -kp system/com.apple.audio.coreaudiod || sudo killall coreaudiod
for _ in $(seq 60); do
  devices="$(system_profiler SPAudioDataType)"
  if grep -q 'BlackHole 2ch' <<< "$devices" && grep -q 'BlackHole 16ch' <<< "$devices"; then
    echo "$devices"
    echo 'DUYDAS_REQUIRE_AUDIO=1' >> "$GITHUB_ENV"
    exit 0
  fi
  sleep 1
done
system_profiler SPAudioDataType
echo 'BlackHole did not come up' >&2
exit 1
