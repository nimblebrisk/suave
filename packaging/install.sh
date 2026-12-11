#!/bin/sh
# Installs Suave from this folder.
#
#   ./install.sh            install for the current user into ~/.local (no root needed)
#   sudo ./install.sh --system   install for all users into /usr/local
#
# Nothing outside the install location is changed: your niri config is left alone.
set -eu

here=$(cd "$(dirname "$0")" && pwd)

if [ "${1:-}" = "--system" ]; then
    prefix=/usr/local
    unit_dir=/usr/local/lib/systemd/user
    doc_dir=/usr/local/share/doc/suave
    scope="all users"
else
    prefix="${HOME}/.local"
    unit_dir="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
    doc_dir="${XDG_DATA_HOME:-$HOME/.local/share}/doc/suave"
    scope="$(id -un)"
fi

# Warn about missing runtime libraries/tools instead of failing halfway.
missing=""
if command -v ldd >/dev/null 2>&1; then
    libs=$(ldd "$here/bin/suave" 2>/dev/null | awk '/not found/ {print $1}')
    [ -n "$libs" ] && missing="$missing $libs"
fi
command -v wpctl >/dev/null 2>&1 || missing="$missing wpctl(wireplumber)"
if [ -n "$missing" ]; then
    echo "Warning: missing dependencies:$missing"
    echo "On Arch: sudo pacman -S --needed gtk4 gtk4-layer-shell wireplumber"
    echo
fi

install -Dm755 "$here/bin/suave" "$prefix/bin/suave"
install -d "$unit_dir"
sed "s|^ExecStart=.*|ExecStart=$prefix/bin/suave|" "$here/suave.service" > "$unit_dir/suave.service"
chmod 644 "$unit_dir/suave.service"
install -Dm644 "$here/README.md" "$doc_dir/README.md"
# niri only finds programs on its own PATH. On a stock Arch login (niri-session or a display
# manager) that is /usr/local/sbin:/usr/local/bin:/usr/bin, which does not include ~/.local/bin.
# So when installing outside it, the niri snippet uses the full path to suave.
niri_default_path="/usr/local/sbin:/usr/local/bin:/usr/bin"
case ":$niri_default_path:" in
    *":$prefix/bin:"*) cmd="suave" ;;
    *) cmd="$prefix/bin/suave" ;;
esac
sed "s|spawn \"suave\"|spawn \"$cmd\"|; s|spawn-at-startup \"suave\"|spawn-at-startup \"$cmd\"|" \
    "$here/niri-example.kdl" > "$doc_dir/niri-example.kdl"
chmod 644 "$doc_dir/niri-example.kdl"

echo "Installed Suave for $scope:"
echo "  $prefix/bin/suave"
echo "  $unit_dir/suave.service"
echo
echo "Next, start it with niri. Either enable the service:"
echo "  systemctl --user enable --now suave.service"
echo "or add these lines to ~/.config/niri/config.kdl"
echo "(saved in $doc_dir/niri-example.kdl):"
echo
grep -v '^//' "$doc_dir/niri-example.kdl" | sed 's/^/    /'
