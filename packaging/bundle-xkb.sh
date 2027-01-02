#!/bin/sh
# Use Ubuntu 22.04 packages pinned from signed Jammy main indexes.
set -eu
tools=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
case "$1" in
 amd64) base=https://archive.ubuntu.com/ubuntu; triplet=x86_64-linux-gnu ;;
 arm64) base=https://ports.ubuntu.com/ubuntu-ports; triplet=aarch64-linux-gnu ;;
 *) exit 2 ;;
esac
out=$2
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
while read -r hash path; do
 case "$path" in *_"$1".deb) ;; *) continue ;; esac
 file=$tmp/package.deb
 if [ -n "${XKB_CACHE:-}" ]; then
  cp "$XKB_CACHE/${path##*/}" "$file"
 else
  curl -fsS --retry 3 "$base/$path" -o "$file"
 fi
 echo "$hash  $file" | sha256sum -c -
 test "$(dpkg-deb -f "$file" Architecture)" = "$1"
 dpkg-deb -x "$file" "$tmp/root"
done < "$tools/xkb.sha256"
for pkg in libxkbcommon0 libxkbcommon-x11-0 libxcb-xkb1; do
 install -Dm644 "$tmp/root/usr/share/doc/$pkg/copyright" "$out/usr/share/doc/$pkg/copyright"
done
for lib in libxkbcommon.so.0 libxkbcommon-x11.so.0 libxcb-xkb.so.1; do
 install -Dm644 "$tmp/root/usr/lib/$triplet/$lib" "$out/usr/lib/$lib"
done
install -m755 "$tools/AppRun" "$out/AppRun"
