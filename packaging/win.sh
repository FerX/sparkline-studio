set -eu
cp -a /checkout /src; cd /src
apt-get update -qq
apt-get install -y --no-install-recommends python3 gcc-mingw-w64-ucrt64 binutils-mingw-w64-ucrt64 mingw-w64-ucrt64-dev 7zip osslsigncode
rustup target add x86_64-pc-windows-gnu
for tool in gcc windres objdump ar ld dlltool;do f=/usr/local/bin/x86_64-w64-mingw32-$tool;printf '#!/bin/sh\nexec x86_64-w64-mingw32ucrt-%s "$@"\n' "$tool" > "$f"; chmod +x "$f";done
set -eu
cd /src
find /usr/lib/gcc/x86_64-w64-mingw32ucrt /usr/x86_64-w64-mingw32ucrt/lib -name '*.a' -exec x86_64-w64-mingw32ucrt-ranlib {} +
printf 'int main(void){return 0;}\n' >/tmp/smoke.c
x86_64-w64-mingw32-gcc /tmp/smoke.c -o /tmp/smoke.exe -Wl,--whole-archive -lgcc_eh -Wl,--no-whole-archive
echo 'UCRT smoke test passed'
export CARGO_BUILD_JOBS=1
python3 -B scripts/build-windows-app.py --output "/out/SparkLine-Studio-Windows-x64-$(cat BUILD_REVISION).zip"
