set -eu
cpu=$1
case "$cpu" in aarch64) arch=arm64;; x86_64) arch=amd64;; *) exit 2;; esac
revision=$(cat /checkout/BUILD_REVISION)
case "$revision" in ''|*[!0-9]*) exit 2;; esac
version=$(python3 - "$revision" <<'PYTHON'
import json, pathlib, re, sys, tomllib
root = pathlib.Path("/checkout")
version = tomllib.loads((root / "Cargo.toml").read_text())["package"]["version"]
channel = json.loads((root / "assets/update-trust.json").read_bytes())["channel"]
if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version) or channel not in ("beta", "stable"):
    raise SystemExit("Invalid package version or channel")
print(version + ("~beta." if channel == "beta" else "-") + sys.argv[1])
PYTHON
)
tmp=$(mktemp -d)
cd "$tmp"
dir=SparkLine-Studio-Linux-$cpu-$revision
tar xzf "/out/$dir.tar.gz"
app=deb/opt/sparkline-studio
mkdir -p "$app" deb/DEBIAN deb/usr/share/applications deb/usr/share/icons/hicolor/256x256/apps deb/usr/bin
cp -a "$dir/." "$app/"
touch "$app/managed.flag"
ln -s /opt/sparkline-studio/sparkline-studio deb/usr/bin/sparkline-studio
cp /checkout/assets/icons/SparkLine.png deb/usr/share/icons/hicolor/256x256/apps/sparkline-studio.png
cat > deb/DEBIAN/control <<END
Package: sparkline-studio
Version: ${version}
Architecture: $arch
Maintainer: SparkLine Studio <noreply@github.com>
Section: graphics
Priority: optional
Depends: libc6 (>= 2.36), libgcc-s1, libstdc++6, libdbus-1-3, libudev1, libx11-6, libxkbcommon0, libxkbcommon-x11-0, libgl1, libwayland-client0, libfontconfig1
Homepage: https://github.com/FerX/sparkline-studio
Description: SparkLine Studio desktop design and job preparation
END
cat > deb/usr/share/applications/sparkline-studio.desktop <<END
[Desktop Entry]
Type=Application
Name=SparkLine Studio
Icon=sparkline-studio
Exec=sparkline-studio
Categories=Graphics;2DGraphics;VectorGraphics;
Terminal=false
END
desktop-file-validate deb/usr/share/applications/*.desktop
deb=/out/sparkline-studio_${version}_$arch.deb
dpkg-deb --root-owner-group -Zxz -z4 --threads-max=2 -b deb "$deb"
dpkg-deb -x "$deb" check
diff -qr deb/opt check/opt
dpkg-deb -f "$deb" Version Architecture
mkdir AppDir
cp -a "$dir/." AppDir/
cp deb/usr/share/applications/*.desktop deb/usr/share/icons/hicolor/*/apps/*.png AppDir/
touch AppDir/appimage.flag
sh /work/bundle-xkb.sh "$arch" AppDir
ln -s sparkline-studio.png AppDir/.DirIcon
runtime=/work/runtime-$cpu
python3 - "$runtime" <<'PYTHON'
import hashlib, json, pathlib, sys
p = pathlib.Path(sys.argv[1])
expected = {r["name"]: r["sha256"] for r in json.loads(p.with_name("runtime.json").read_bytes())}
if hashlib.sha256(p.read_bytes()).hexdigest() != expected[p.name]:
    raise SystemExit("Unexpected AppImage runtime")
PYTHON
img=/out/$dir.AppImage
mksquashfs AppDir fs -noappend -all-root -processors 2 -no-progress -comp gzip
cat "$runtime" fs > "$img"
chmod +x "$img"
unsquashfs -processors 2 -no-progress -offset "$(stat -c %s "$runtime")" "$img"
diff -qr AppDir squashfs-root
file "$img" AppDir/sparkline-studio
if [ "$cpu" = "$(uname -m)" ];then
 "$img" --appimage-extract-and-run --version
fi
