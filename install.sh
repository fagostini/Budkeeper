#!/bin/sh
# Installs or updates Earmark for the current user, and (re)starts the service.
set -eu
cd "$(dirname "$0")"
cargo install --locked --path .
id=io.github.fagostini.Earmark
bin="${CARGO_HOME:-$HOME/.cargo}/bin"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
config="${XDG_CONFIG_HOME:-$HOME/.config}"

# Names used before the first release.
rm -f "$data/applications/org.earmark.Earmark.desktop" \
    "$data/dbus-1/services/org.earmark.Daemon1.service"

mkdir -p "$data/applications" "$data/icons/hicolor/scalable/apps" \
    "$data/dbus-1/services" "$config/autostart"
cp "data/$id.svg" "$data/icons/hicolor/scalable/apps/"
sed "s|^Exec=|&$bin/|" "data/$id.desktop" > "$data/applications/$id.desktop"

cat > "$config/autostart/earmark.desktop" <<END
[Desktop Entry]
Type=Application
Name=Earmark
Comment=Headphone battery and noise control in the tray
Exec=$bin/earmark daemon
Icon=$id
Terminal=false
END

# Lets the window start the service when it isn't running.
cat > "$data/dbus-1/services/$id.Daemon1.service" <<END
[D-BUS Service]
Name=$id.Daemon1
Exec=$bin/earmark daemon
END

pkill -xf "$bin/earmark daemon" || true
gio launch "$config/autostart/earmark.desktop" > /dev/null 2>&1 &
