#!/bin/sh
# Run in a disposable, offline Jammy container with --init and Xvfb.
set -eu
if ldconfig -p | grep -q libxkbcommon-x11; then
 echo "Host provides XKB X11" >&2
 exit 2
fi
export LC_ALL=C.UTF-8 LIBGL_ALWAYS_SOFTWARE=1
xvfb-run -a sh -ec '
 "$1" --appimage-extract-and-run &
 pid=$!
 trap "kill $pid 2>/dev/null || true" EXIT
 for i in $(seq 1 60); do
  kill -0 "$pid"
  if xwininfo -root -tree | grep -q "\"sparkline-studio\""; then
   sleep 3
   xwininfo -root -tree | grep "\"sparkline-studio\""
   for lib in libxkbcommon.so.0 libxkbcommon-x11.so.0 libxcb-xkb.so.1; do
    grep -Fh "/usr/lib/$lib" /proc/[0-9]*/maps 2>/dev/null | grep -m1 "/appimage_extracted_"
   done
   exit 0
  fi
  sleep .5
 done
 exit 1
' _ "$1"
