#!/bin/sh
# Installs Suave from this folder.
#
#   ./install.sh            install for the current user into ~/.local (no root needed)
#   sudo ./install.sh --system   install for all users into /usr/local
#
# Nothing outside the install location is changed: your niri config is left alone. The one
# exception: --system also adds a polkit rule to /usr/share/polkit-1/actions (polkit only
# looks there), so Suave Settings can offer Performance mode on every computer.
set -eu

here=$(cd "$(dirname "$0")" && pwd)

if [ "${1:-}" = "--system" ]; then
    prefix=/usr/local
    unit_dir=/usr/local/lib/systemd/user
    doc_dir=/usr/local/share/doc/suave
    apps_dir=/usr/local/share/applications
    icons_dir=/usr/local/share/icons/hicolor/scalable/apps
    scope="all users"
else
    prefix="${HOME}/.local"
    unit_dir="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
    doc_dir="${XDG_DATA_HOME:-$HOME/.local/share}/doc/suave"
    apps_dir="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
    icons_dir="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/apps"
    scope="$(id -un)"
fi
desktop_file=io.github.nimblebrisk.Suave.Settings.desktop
files_desktop=io.github.nimblebrisk.Suave.Files.desktop

# Install the programs Suave relies on (the same list as the Arch package's dependencies).
companions="gtk4 gtk4-layer-shell niri xwayland-satellite xdg-desktop-portal xdg-desktop-portal-gtk
xdg-desktop-portal-gnome gnome-keyring noto-fonts noto-fonts-emoji noto-fonts-cjk pipewire-pulse
wireplumber foot swaybg wlsunset swayidle wl-clipboard wtype wf-recorder slurp curl firefox papers mpv mpv-mpris amberol gst-libav pacman-contrib
networkmanager bluez bluez-utils upower power-profiles-daemon udisks2 polkit cups cups-filters avahi"
if command -v pacman >/dev/null 2>&1; then
    # pacman -T lists the ones not satisfied yet.
    missing=$(pacman -T $companions 2>/dev/null || true)
    if command -v tlp >/dev/null 2>&1; then
        missing=$(printf '%s\n' "$missing" | grep -vx power-profiles-daemon || true)
    fi
    missing=$(echo $missing)
    if [ -n "$missing" ]; then
        echo "Suave relies on these programs, which aren't installed yet:"
        echo "  $missing"
        sudo=sudo
        [ "$(id -u)" = 0 ] && sudo=
        answer=n
        if [ -t 0 ]; then
            printf 'Install them now? [Y/n] '
            read -r answer || answer=n
        fi
        case "$answer" in
            ""|y|Y|yes) $sudo pacman -S --needed $missing || echo "Not installed; Suave Settings -> About -> System Check lists what's left." ;;
            *) echo "Later: sudo pacman -S --needed $missing" ;;
        esac
        echo
    fi
else
    echo "Note: this isn't an Arch system. Install these with your package manager:"
    echo "  $companions"
    echo
fi

install -Dm755 "$here/bin/suave" "$prefix/bin/suave"
install -Dm755 "$here/bin/suave-settings" "$prefix/bin/suave-settings"
install -Dm755 "$here/bin/suave-files" "$prefix/bin/suave-files"
install -Dm755 "$here/bin/suave-clipboard" "$prefix/bin/suave-clipboard"
for app in Photos Text; do
    bin=suave-$(echo "$app" | tr '[:upper:]' '[:lower:]')
    install -Dm755 "$here/bin/$bin" "$prefix/bin/$bin"
    entry=io.github.nimblebrisk.Suave.$app.desktop
    install -d "$apps_dir"
    sed "s|^Exec=$bin|Exec=$prefix/bin/$bin|" "$here/$entry" > "$apps_dir/$entry"
    chmod 644 "$apps_dir/$entry"
    install -Dm644 "$here/io.github.nimblebrisk.Suave.$app.svg" "$icons_dir/io.github.nimblebrisk.Suave.$app.svg"
done
# The Performance mode helper runs as root, so it must sit where only root can change it:
# only with --system.
policy=""
if [ "$prefix" = /usr/local ]; then
    install -Dm755 "$here/bin/suave-power-helper" /usr/local/lib/suave/suave-power-helper
    policy=/usr/share/polkit-1/actions/io.github.nimblebrisk.Suave.local.policy
    install -d /usr/share/polkit-1/actions
    sed -e 's|/usr/lib/suave/suave-power-helper|/usr/local/lib/suave/suave-power-helper|' \
        -e 's|io.github.nimblebrisk.Suave.cpu-performance|io.github.nimblebrisk.Suave.local.cpu-performance|' \
        "$here/io.github.nimblebrisk.Suave.policy" > "$policy"
    chmod 644 "$policy"
    # Which of the apps Suave installs open what, until you choose otherwise.
    install -Dm644 "$here/niri-mimeapps.list" /usr/local/share/applications/niri-mimeapps.list
fi
# The launcher finds Suave Settings through this file. Point it at the installed program,
# since ~/.local/bin may not be on niri's PATH.
install -d "$apps_dir"
sed "s|^Exec=.*|Exec=$prefix/bin/suave-settings|" "$here/$desktop_file" > "$apps_dir/$desktop_file"
chmod 644 "$apps_dir/$desktop_file"
sed "s|^Exec=suave-files|Exec=$prefix/bin/suave-files|" "$here/$files_desktop" > "$apps_dir/$files_desktop"
chmod 644 "$apps_dir/$files_desktop"
install -Dm644 "$here/io.github.nimblebrisk.Suave.Files.svg" "$icons_dir/io.github.nimblebrisk.Suave.Files.svg"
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
echo "  $prefix/bin/suave-settings"
echo "  $prefix/bin/suave-files"
echo "  $prefix/bin/suave-photos"
echo "  $prefix/bin/suave-text"
echo "  $prefix/bin/suave-clipboard"
echo "  $apps_dir/$desktop_file"
echo "  $apps_dir/$files_desktop"
echo "  $unit_dir/suave.service"
if [ -n "$policy" ]; then
    echo "  /usr/local/lib/suave/suave-power-helper"
    echo "  $policy"
else
    echo
    echo "Note: Performance mode on computers where power-profiles-daemon has none needs a"
    echo "system-wide install (sudo ./install.sh --system)."
fi
echo
echo "Choose default apps in Suave Settings → Default Apps."
echo
echo "To open folders with Suave Files (from other apps and \"Show in Folder\"), run:"
echo "  xdg-mime default $files_desktop inode/directory"
echo
echo "Network, Bluetooth, power modes and printing need their service running:"
echo "open Suave Settings -> About -> System Check and press Turn On."
echo
echo "Next, start it with niri. Either enable the service:"
echo "  systemctl --user enable --now suave.service"
echo "or add these lines to ~/.config/niri/config.kdl"
echo "(saved in $doc_dir/niri-example.kdl):"
echo
grep -v '^//' "$doc_dir/niri-example.kdl" | sed 's/^/    /'
