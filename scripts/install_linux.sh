#!/bin/sh
# Builds the launcher and installs it for the current user, without root.
#   scripts/install_linux.sh              build and install (or update)
#   scripts/install_linux.sh --uninstall  remove it; settings and shader caches stay
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
data=${XDG_DATA_HOME:-$HOME/.local/share}
config=${XDG_CONFIG_HOME:-$HOME/.config}
bin=$HOME/.local/bin/noexcuse-launcher
# The launcher uses this name as its window class, which is how desktops find the icon.
entry=$data/applications/noexcuse-launcher.desktop
icon=$data/icons/hicolor/256x256/apps/noexcuse-launcher.png

if [ "${1:-}" = "--uninstall" ]; then
    rm -f "$bin" "$entry" "$icon" "$config/autostart/noexcuse-launcher.desktop"
    echo "NoExcuse Launcher removed. Settings are still in $data/NoExcuseLauncher."
    exit 0
fi

cd "$root/launcher-rs"
cargo build --release --locked
install -Dm755 "${CARGO_TARGET_DIR:-target}/release/NoExcuseLauncher" "$bin"
install -Dm644 "$root/assets/noexcuse.png" "$icon"
mkdir -p "$(dirname "$entry")"
cat > "$entry" <<EOF
[Desktop Entry]
Type=Application
Name=NoExcuse Launcher
Comment=Install, update and configure NoExcuse-FG and NoExcuse-SR
TryExec=$bin
Exec="$bin"
Icon=noexcuse-launcher
Terminal=false
Categories=Game;
StartupWMClass=noexcuse-launcher
EOF
echo "Installed. Start NoExcuse Launcher from the application menu or run $bin"
