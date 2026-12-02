#!/bin/sh
set -eu

image-compressor serve --host 127.0.0.1 --port 4173 &
server_pid=$!

cleanup() {
  kill "$server_pid" 2>/dev/null || true
}
trap cleanup EXIT INT TERM

caddy run --config /etc/caddy/Caddyfile --adapter caddyfile
