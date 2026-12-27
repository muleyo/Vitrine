#!/bin/sh
# Installs Vitrine for the current user. Run with --remove to undo it.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
bin="$HOME/.local/bin"
share="${XDG_DATA_HOME:-$HOME/.local/share}"
icon="$share/icons/hicolor/scalable/apps/vitrine.svg"
entry="$share/applications/vitrine.desktop"

if [ "${1:-}" = "--remove" ]; then
    rm -f "$bin/vitrine" "$icon" "$entry"
    echo "Vitrine is removed. Your settings and login are still in $share/vitrine."
    exit 0
fi

install -Dm755 "$here/vitrine" "$bin/vitrine"
install -Dm644 "$here/vitrine.svg" "$icon"
mkdir -p "$(dirname "$entry")"
# Menus do not always look in ~/.local/bin, so the entry gets full paths.
sed -e "s|^Exec=.*|Exec=$bin/vitrine|" -e "s|^Icon=.*|Icon=$icon|" "$here/vitrine.desktop" > "$entry"
echo "Vitrine is installed, you can find it in your app menu."
