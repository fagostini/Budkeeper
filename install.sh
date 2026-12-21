#!/bin/sh
# Installs or updates Earmark for the current user, and (re)starts the service.
set -eu
cd "$(dirname "$0")"
cargo install --locked --path .
bin="${CARGO_HOME:-$HOME/.cargo}/bin"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
config="${XDG_CONFIG_HOME:-$HOME/.config}"
mkdir -p "$data/applications" "$data/dbus-1/services" "$config/autostart"

cat > "$data/applications/org.earmark.Earmark.desktop" <<END
[Desktop Entry]
Type=Application
Name=Earmark
Comment=Headphone battery, noise control and equalizer
Exec=$bin/earmark-app
Icon=audio-headphones
Categories=AudioVideo;Audio;
END

cat > "$config/autostart/earmark.desktop" <<END
[Desktop Entry]
Type=Application
Name=Earmark
Comment=Headphone battery and noise control in the tray
Exec=$bin/earmark daemon
Icon=audio-headphones
Terminal=false
END

# Lets the window start the service when it isn't running.
cat > "$data/dbus-1/services/org.earmark.Daemon1.service" <<END
[D-BUS Service]
Name=org.earmark.Daemon1
Exec=$bin/earmark daemon
END

pkill -xf "$bin/earmark daemon" || true
gio launch "$config/autostart/earmark.desktop" > /dev/null 2>&1 &
