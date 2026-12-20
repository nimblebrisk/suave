#!/usr/bin/env bash
# Builds the release artifacts into dist/:
#
#   suave-VERSION.tar.gz                source tarball (attach to the GitHub release vVERSION;
#                                       the PKGBUILD downloads it from there)
#   suave-VERSION-ARCH.tar.gz           prebuilt binary + install.sh/uninstall.sh
#   suave-VERSION-ARCH.pkg.tar.zst      prebuilt Arch package (pacman -U)
#   suave.db                            package repository: updates through pacman
#   PKGBUILD, .SRCINFO                  for building from source / the AUR
#   SHA256SUMS
#
# Nothing is installed on the build machine.
set -euo pipefail
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
arch=$(uname -m)
dist=dist
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Build for a baseline CPU, never for the build machine's (e.g. -C target-cpu=native),
# so the binary runs on old laptops without AVX/AVX2.
case "$arch" in
    x86_64) baseline="-C target-cpu=x86-64" ;;
    *) baseline="" ;;
esac
export RUSTFLAGS="$baseline"

echo "==> Building suave $version for $arch (generic CPU)"
cargo build --release --locked
cargo test --release --locked --quiet

rm -rf "$dist"
mkdir -p "$dist"

echo "==> Source tarball"
src="suave-$version.tar.gz"
tar -czf "$dist/$src" --transform "s,^,suave-$version/," \
    Cargo.toml Cargo.lock README.md LICENSE .gitignore src packaging scripts

echo "==> Binary tarball"
stage="$work/suave-$version-$arch"
install -Dm755 target/release/suave "$stage/bin/suave"
install -Dm755 target/release/suave-settings "$stage/bin/suave-settings"
install -Dm755 target/release/suave-files "$stage/bin/suave-files"
install -Dm755 target/release/suave-photos "$stage/bin/suave-photos"
install -Dm755 target/release/suave-text "$stage/bin/suave-text"
install -Dm755 target/release/suave-clipboard "$stage/bin/suave-clipboard"
install -Dm755 target/release/suave-power-helper "$stage/bin/suave-power-helper"
install -m755 packaging/install.sh packaging/uninstall.sh "$stage/"
install -m644 packaging/suave.service packaging/niri-example.kdl \
    packaging/io.github.nimblebrisk.Suave.Settings.desktop packaging/io.github.nimblebrisk.Suave.policy \
    packaging/niri-mimeapps.list \
    packaging/io.github.nimblebrisk.Suave.Files.desktop packaging/io.github.nimblebrisk.Suave.Files.svg \
    packaging/io.github.nimblebrisk.Suave.Photos.desktop packaging/io.github.nimblebrisk.Suave.Photos.svg \
    packaging/io.github.nimblebrisk.Suave.Text.desktop packaging/io.github.nimblebrisk.Suave.Text.svg \
    README.md LICENSE "$stage/"
tar -czf "$dist/suave-$version-$arch.tar.gz" -C "$work" "suave-$version-$arch"

echo "==> PKGBUILD"
sum=$(sha256sum "$dist/$src" | cut -d' ' -f1)
sed "s/^sha256sums=.*/sha256sums=('$sum')/" packaging/arch/PKGBUILD > "$dist/PKGBUILD"

if command -v makepkg >/dev/null 2>&1; then
    echo "==> Arch package"
    pkgwork="$work/arch"
    mkdir -p "$pkgwork"
    # The source tarball sits in SRCDEST under its download name, so makepkg uses it
    # instead of fetching it from GitHub.
    cp "$dist/PKGBUILD" "$dist/$src" "$pkgwork/"
    # Use the system's makepkg settings, but force portable compiler flags.
    conf="$work/makepkg.conf"
    cat /etc/makepkg.conf > "$conf"
    cat >> "$conf" <<EOF
CFLAGS="-march=${arch/_/-} -mtune=generic -O2 -pipe -fno-plt"
CXXFLAGS="\$CFLAGS"
RUSTFLAGS="-C opt-level=3 $baseline"
PKGDEST="$PWD/$dist"
SRCDEST="$pkgwork"
BUILDDIR="$pkgwork/build"
EOF
    [ "$arch" = x86_64 ] || sed -i '/^CFLAGS="-march=/d' "$conf"
    # --nodeps: we only produce a package here; dependencies are checked when it's installed.
    (cd "$pkgwork" && makepkg --config "$conf" --force --nodeps --noconfirm --cleanbuild)
    (cd "$pkgwork" && makepkg --config "$conf" --printsrcinfo) > "$dist/.SRCINFO"
    # Drop the package release number (the "-1") from the file name. pacman reads the
    # version from inside the package, so the name doesn't matter to it.
    for pkg in "$dist"/suave-"$version"-*-"$arch".pkg.tar.zst; do
        [ -e "$pkg" ] && mv -f "$pkg" "$dist/suave-$version-$arch.pkg.tar.zst"
    done
    # The package repository pacman reads from the release (see src/own_updates.rs). It names
    # the package file, so it's made after the renaming.
    echo "==> Package repository"
    repo-add -q "$work/suave.db.tar.gz" "$dist/suave-$version-$arch.pkg.tar.zst"
    cp "$work/suave.db.tar.gz" "$dist/suave.db"
else
    echo "==> makepkg not found; skipping the Arch package"
fi

(cd "$dist" && sha256sum -- *.tar.gz *.pkg.tar.zst suave.db 2>/dev/null > SHA256SUMS || true)
if [[ -n "${SUAVE_SIGNING_KEY:-}" ]]; then
    echo "==> Signing release artifacts"
    "$PWD/scripts/sign-release.sh"
fi
echo "==> Done:"
ls -lh "$dist"
