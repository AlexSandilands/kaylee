#!/usr/bin/env bash
# rc-panelog.sh <file> [max-bytes] — append stdin to <file>, keeping it bounded:
# when <file> reaches max-bytes it is moved to <file>.1 (replacing the previous one)
# and a new file is started. Used by rc-run.sh as the `tmux pipe-pane` command, so
# stdin is the raw pane output (terminal escape sequences included; view with less -R).
set -u

file="${1:?usage: rc-panelog.sh <file> [max-bytes]}"
max="${2:-5242880}"
[[ "$max" =~ ^[0-9]+$ ]] && ((max > 0)) || max=5242880

while true; do
    size="$(stat -c %s "$file" 2>/dev/null || echo 0)"
    if ((size >= max)); then
        mv -f "$file" "$file.1"
        size=0
    fi
    # dd copies each read straight through (no buffering) and stops after the room left.
    dd bs=4096 iflag=count_bytes count="$((max - size))" oflag=append conv=notrunc \
        of="$file" status=none || break
    # Stopped short of the limit: stdin reached end of file (the pane closed).
    size="$(stat -c %s "$file" 2>/dev/null || echo 0)"
    ((size < max)) && break
done
