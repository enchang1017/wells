#!/bin/sh
count=0

render() {
  printf '%s\n' "{\"type\":\"panel\",\"panel\":\"hello\",\"title\":\"Hello\",\"message\":\"Refreshed $count times\",\"items\":[{\"id\":\"greeting\",\"label\":\"Hello from a sandboxed extension\",\"status\":\"ok\"},{\"id\":\"count\",\"label\":\"Refresh count\",\"detail\":\"$count\",\"status\":\"idle\"}]}"
}

render
while IFS= read -r line; do
  case "$line" in
    *'"type":"ping"'*) printf '%s\n' '{"type":"heartbeat"}' ;;
    *'"action":"refresh"'*) count=$((count + 1)); render ;;
    *'"action":"reset"'*) count=0; render ;;
    *'"type":"shutdown"'*) exit 0 ;;
  esac
done
