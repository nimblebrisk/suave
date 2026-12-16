#!/bin/sh
# Removes Suave installed by install.sh. Use the same flag you installed with:
#
#   ./uninstall.sh            remove the per-user install from ~/.local
#   sudo ./uninstall.sh --system   remove the system-wide install from /usr/local
#
# Your settings in ~/.config/suave are kept; delete that folder yourself to reset them.
set -eu

if [ "${1:-}" = "--system" ]; then
    prefix=/usr/local
    unit_dir=/usr/local/lib/systemd/user
    doc_dir=/usr/local/share/doc/suave
    apps_dir=/usr/local/share/applications
    icons_dir=/usr/local/share/icons/hicolor/scalable/apps
else
    prefix="${HOME}/.local"
    unit_dir="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
    doc_dir="${XDG_DATA_HOME:-$HOME/.local/share}/doc/suave"
    apps_dir="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
    icons_dir="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/apps"
    systemctl --user disable --now suave.service 2>/dev/null || true
fi

rm -f "$prefix/bin/suave" "$prefix/bin/suave-settings" "$prefix/bin/suave-clipboard" "$prefix/bin/suave-files" \
    "$prefix/bin/suave-photos" "$prefix/bin/suave-text" \
    "$apps_dir/io.github.nimblebrisk.Suave.Photos.desktop" "$icons_dir/io.github.nimblebrisk.Suave.Photos.svg" \
    "$apps_dir/io.github.nimblebrisk.Suave.Text.desktop" "$icons_dir/io.github.nimblebrisk.Suave.Text.svg" \
    "$unit_dir/suave.service" "$apps_dir/io.github.nimblebrisk.Suave.Settings.desktop" \
    "$apps_dir/io.github.nimblebrisk.Suave.Files.desktop" "$icons_dir/io.github.nimblebrisk.Suave.Files.svg"
rm -rf "$doc_dir"
if [ "$prefix" = /usr/local ]; then
    # Put the CPU back to its normal speed before removing the helper that changed it.
    [ -x /usr/local/lib/suave/suave-power-helper ] && /usr/local/lib/suave/suave-power-helper default || true
    rm -rf /usr/local/lib/suave
    rm -f /usr/local/share/applications/niri-mimeapps.list
    rm -f /usr/share/polkit-1/actions/io.github.nimblebrisk.Suave.local.policy
fi
echo "Suave removed. Settings kept in ${XDG_CONFIG_HOME:-\$HOME/.config}/suave."
niri_dir="${XDG_CONFIG_HOME:-$HOME/.config}/niri"
if [ -f "$niri_dir/suave.kdl" ]; then
    echo
    echo "Suave Settings was connected to niri's config. To undo that, restore your backup:"
    echo "  cp $niri_dir/config.kdl.suave-backup $niri_dir/config.kdl"
    echo "or delete the line  include \"suave.kdl\"  near the end of $niri_dir/config.kdl"
    echo "and remove the /- in front of options Suave took over (e.g. /-tap). Then delete"
    echo "$niri_dir/suave.kdl."
fi
