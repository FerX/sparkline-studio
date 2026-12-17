set -eu
cp -a /checkout /src
cd /src
apt-get update -qq
apt-get install -y --no-install-recommends python3 pkg-config libdbus-1-dev libudev-dev binutils
rustup toolchain list
python3 -B scripts/build-linux-app.py --output "/out/SparkLine-Studio-Linux-$(uname -m)-$(cat BUILD_REVISION).tar.gz"
