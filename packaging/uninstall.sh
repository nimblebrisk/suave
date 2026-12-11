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
else
    prefix="${HOME}/.local"
    unit_dir="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
    doc_dir="${XDG_DATA_HOME:-$HOME/.local/share}/doc/suave"
    systemctl --user disable --now suave.service 2>/dev/null || true
fi

rm -f "$prefix/bin/suave" "$unit_dir/suave.service"
rm -rf "$doc_dir"
echo "Suave removed. Settings kept in ${XDG_CONFIG_HOME:-\$HOME/.config}/suave."
