#!/bin/sh
# Builds every package into dist/. Needs podman; nothing is installed on this system.
set -e
cd "$(dirname "$0")/.."
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1); export VERSION
rm -rf dist; mkdir -p dist/stage target/release-build
podman build -q -t guestshare-build -f packaging/Containerfile packaging
podman run --rm -v "$PWD:/src" -w /src -e CARGO_HOME=/src/target/release-build/cargo -e CARGO_TARGET_DIR=/src/target/release-build guestshare-build cargo build --release --locked
python3 packaging/third-party.py > dist/THIRD-PARTY.txt
make install NOTICES=dist/THIRD-PARTY.txt DESTDIR=dist/stage PREFIX=/usr BIN=target/release-build/release/guestshare
for f in deb rpm archlinux; do
  podman run --rm -v "$PWD/dist:/work" -v "$PWD/packaging:/p:ro" -w /work -e VERSION docker.io/goreleaser/nfpm:latest package -f /p/nfpm.yaml -p $f -t /work/
done
D=guestshare-$VERSION-linux-x86_64; mkdir -p "dist/$D"
cp -r dist/stage/usr/. "dist/$D/"; cp README.md "dist/$D/"
tar -C dist --owner=0 --group=0 -czf "dist/$D.tar.gz" "$D"
rm -rf "dist/$D" dist/stage dist/THIRD-PARTY.txt
(cd dist && sha256sum guestshare* > SHA256SUMS && cat SHA256SUMS)
