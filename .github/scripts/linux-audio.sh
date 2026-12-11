#!/usr/bin/env bash
# Starts a sound server of its own, PulseAudio or PipeWire with its PulseAudio service, for the
# audio tests, with a null sink as the default and its monitor as the default source, then runs
# the command given and stops the server. Meant for CI and containers; the server, its clients
# and its state stay apart from a desktop's. Usage: linux-audio.sh pulseaudio|pipewire command...
set -euo pipefail

server="$1"
shift
# WirePlumber, which links streams to devices and keeps the defaults, needs a session bus: one
# of its own.
if [ "$server" = pipewire ] && [ -z "${DUYDAS_AUDIO_BUS:-}" ]; then
  DUYDAS_AUDIO_BUS=1 exec dbus-run-session -- bash "$0" "$server" "$@"
fi
XDG_RUNTIME_DIR="$(mktemp -d)"
chmod 700 "$XDG_RUNTIME_DIR"
XDG_CONFIG_HOME="$XDG_RUNTIME_DIR/config"
XDG_STATE_HOME="$XDG_RUNTIME_DIR/state"
PULSE_STATE_PATH="$XDG_RUNTIME_DIR/pulse-state"
PULSE_SERVER="unix:$XDG_RUNTIME_DIR/pulse/native"
PIPEWIRE_RUNTIME_DIR="$XDG_RUNTIME_DIR"
export XDG_RUNTIME_DIR XDG_CONFIG_HOME XDG_STATE_HOME PULSE_STATE_PATH PULSE_SERVER \
  PIPEWIRE_RUNTIME_DIR
unset PULSE_RUNTIME_PATH PULSE_COOKIE PIPEWIRE_REMOTE PIPEWIRE_CORE
log="$XDG_RUNTIME_DIR/server.log"
trap 'kill $(jobs -p) 2>/dev/null || true' EXIT

case "$server" in
  pulseaudio)
    pulseaudio --daemonize=no --exit-idle-time=-1 --log-target=stderr > "$log" 2>&1 &
    ;;
  pipewire)
    pipewire > "$log" 2>&1 &
    # WirePlumber gives up when PipeWire does not answer yet.
    pipewire_ready() {
      timeout 2 pw-cli info 0 2> /dev/null | grep -c 'object.id = "0"' > /dev/null
    }
    for _ in $(seq 100); do
      pipewire_ready && break
      sleep 0.1
    done
    if ! pipewire_ready; then
      echo "PipeWire does not answer" >&2
      cat "$log"
      exit 1
    fi
    wireplumber >> "$log" 2>&1 &
    pipewire-pulse >> "$log" 2>&1 &
    ;;
  *)
    echo "unknown sound server: $server" >&2
    exit 2
    ;;
esac

for _ in $(seq 100); do
  pactl info > /dev/null 2>&1 && break
  sleep 0.1
done
if ! pactl info; then
  cat "$log"
  exit 1
fi
pactl load-module module-null-sink sink_name=duydas_test rate=48000 channels=2 > /dev/null
# pipewire-pulse refuses to set a default ("Not supported") until WirePlumber has published where
# it keeps them, and WirePlumber may take a moment to apply one.
defaults_set() {
  [ "$(pactl get-default-sink)" = duydas_test ] &&
    [ "$(pactl get-default-source)" = duydas_test.monitor ]
}
for _ in $(seq 100); do
  pactl set-default-sink duydas_test 2> /dev/null &&
    pactl set-default-source duydas_test.monitor 2> /dev/null &&
    defaults_set && break
  sleep 0.1
done
if ! defaults_set; then
  pactl set-default-sink duydas_test || true
  pactl set-default-source duydas_test.monitor || true
  echo "the defaults stayed $(pactl get-default-sink) and $(pactl get-default-source)" >&2
  cat "$log"
  exit 1
fi
# A sound card's monitor runs on the card's clock. PulseAudio's null sink renders its monitor in
# blocks of up to 2 s while nothing plays into it, and after a suspend, so there silence plays
# into it all along, and it is not suspended.
if [ "$server" = pulseaudio ]; then
  pactl unload-module module-suspend-on-idle
  pacat --latency-msec=20 --device=duydas_test --format=float32le --rate=48000 --channels=2 \
    < /dev/zero &
fi
pactl list short sinks
pactl list short sources

DUYDAS_REQUIRE_AUDIO=1 "$@" || { cat "$log"; exit 1; }
