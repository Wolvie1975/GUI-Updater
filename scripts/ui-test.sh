#!/bin/sh
# Plays every demo run in the real window, without showing it on screen.
# Set SNAPSHOT_DIR to an existing folder to save a picture of each state.
set -eu
cd "$(dirname "$0")/.."
gtk4-broadwayd --address 127.0.0.1 --port 8097 :97 >/dev/null 2>&1 &
server=$!
trap 'kill $server' EXIT
sleep 1
GDK_BACKEND=broadway BROADWAY_DISPLAY=:97 GSK_RENDERER=cairo GSETTINGS_BACKEND=memory \
    cargo test every_demo_run -- --ignored
