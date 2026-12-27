#!/bin/sh
# Packs target/release/vitrine into dist/ as a tarball and an AppImage.
# Needs appimagetool in the PATH.
set -eu

cd "$(dirname "$0")/../.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
arch=$(uname -m)
name="vitrine-$version-linux-$arch"
work=target/package
rm -rf "$work"
mkdir -p "$work/$name" "$work/AppDir/usr/bin" "$work/AppDir/usr/share/licenses/vitrine" dist

cp target/release/vitrine assets/vitrine.svg assets/vitrine.desktop packaging/linux/install.sh LICENSE README.md "$work/$name/"
[ -f THIRD-PARTY-LICENSES.txt ] && cp THIRD-PARTY-LICENSES.txt "$work/$name/"
tar -C "$work" -czf "dist/$name.tar.gz" "$name"

app="$work/AppDir"
cp target/release/vitrine "$app/usr/bin/"
cp LICENSE "$app/usr/share/licenses/vitrine/"
[ -f THIRD-PARTY-LICENSES.txt ] && cp THIRD-PARTY-LICENSES.txt "$app/usr/share/licenses/vitrine/"
cp assets/vitrine.desktop assets/vitrine.svg "$app/"
ln -s vitrine.svg "$app/.DirIcon"
ln -s usr/bin/vitrine "$app/AppRun"
ARCH=$arch appimagetool --no-appstream "$app" "dist/Vitrine-$version-$arch.AppImage"
ls -lh dist
