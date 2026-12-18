#!/usr/bin/env bash
set -euo pipefail

export DISPLAY="${DISPLAY:-:99}"
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/tmp/runtime-streamu}"
mkdir -p "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR"

# Start virtual X11 display if not already provided by host
if [ -z "${USE_HOST_DISPLAY:-}" ]; then
  Xvfb "$DISPLAY" -screen 0 "${STREAMU_SCREEN_RES:-1920x1080x24}" -ac +extension GLX +render -noreset &
  sleep 1
fi

# Start PipeWire / PulseAudio user audio session for isolated audio capture
if command -v pipewire >/dev/null 2>&1; then
  pipewire &
  pipewire-pulse &
  sleep 0.5
fi

CONFIG_PATH="${STREAMU_CONFIG_PATH:-/config/streamu.toml}"
exec streamu run --config "$CONFIG_PATH"
