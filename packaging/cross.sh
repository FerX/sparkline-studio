set -eu
cp -a /checkout /src;cd /src
dpkg --add-architecture amd64
apt-get update -qq
apt-get install -y --no-install-recommends python3 gcc-x86-64-linux-gnu g++-x86-64-linux-gnu pkg-config libdbus-1-dev:amd64 libudev-dev:amd64 binutils
rustup target add x86_64-unknown-linux-gnu
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-linux-gnu-gcc
export CC_x86_64_unknown_linux_gnu=x86_64-linux-gnu-gcc CXX_x86_64_unknown_linux_gnu=x86_64-linux-gnu-g++ AR_x86_64_unknown_linux_gnu=x86_64-linux-gnu-ar
export PKG_CONFIG_ALLOW_CROSS=1 PKG_CONFIG_LIBDIR_x86_64_unknown_linux_gnu=/usr/lib/x86_64-linux-gnu/pkgconfig:/usr/share/pkgconfig
export PYTHONPATH=/src/scripts
python3 -B - <<'PY'
import os,runpy,package_source,package_privacy
from pathlib import Path
m=runpy.run_path("scripts/build-linux-app.py")
root=Path.cwd()
target="x86_64-unknown-linux-gnu"
env=package_privacy.compiler_environment(package_privacy.path_mappings(root,os.environ))
env['CARGO_TARGET_DIR']=str(root/'target')
release=root/'target'/target/'release'
artifacts={'gui':release/m['GUI']}
artifacts.update({key:release/entry[0] for key,entry in m['WORKERS'].items()})
before=package_source.snapshot(root)
assert not before['dirty']
m['build'](target,env)
package_source.record(root,release/'compilation-receipt.json',before,artifacts,target,'release')
package_source.verify(root,release/'compilation-receipt.json',artifacts,target,'release')
dest=Path('/out/cross')
dest.mkdir(exist_ok=True)
import shutil
for f in [*artifacts.values(),release/'compilation-receipt.json']:
 shutil.copy2(f,dest/f.name)
PY
