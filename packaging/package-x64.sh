set -eu
cp -a /checkout /src; cd /src
apt-get update -qq
apt-get install -y --no-install-recommends python3 pkg-config libdbus-1-dev libudev-dev binutils
mkdir -p target/x86_64-unknown-linux-gnu/release
cp /out/cross/* target/x86_64-unknown-linux-gnu/release/
cargo fetch --target x86_64-unknown-linux-gnu --locked
for w in pdf-runtime scripting-runtime; do cargo +1.96.0 fetch --target x86_64-unknown-linux-gnu --locked --manifest-path "$w/Cargo.toml";done
python3 -B scripts/build-linux-app.py --skip-build --output "/out/SparkLine-Studio-Linux-x86_64-$(cat BUILD_REVISION).tar.gz"
