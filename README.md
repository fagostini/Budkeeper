<div align="center">

<img src="data/io.github.fagostini.Budkeeper.svg" alt="Budkeeper icon: two earbuds in an open case" width="128">

# Budkeeper

**Control Sennheiser headphones from Linux, without a phone.**

[![Latest release](https://img.shields.io/github/v/release/fagostini/Budkeeper)](https://github.com/fagostini/Budkeeper/releases/latest)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](LICENSE)

<img src="data/screenshot.png" alt="Budkeeper window with battery levels, noise mode, touch controls and equalizer" width="320">

</div>

## Features

- **Battery** levels for the left earbud, right earbud and case
- **Noise modes:** noise cancelling, anti-wind, transparency or off
- **Transparency strength:** low, medium or high
- **Equalizer** with named presets
- **Touch controls** on or off
- **Three ways to use it:** a window, a tray icon and a command line

What is available depends on the headphones.

## Supported headphones

| Model | Status |
|---|---|
| MOMENTUM Sport | Tested, firmware 3.18.51 |
| MOMENTUM 4, ACCENTUM, ACCENTUM Plus | Same protocol, untested. Reports welcome |

Settings are confirmed by reading them back from the headphones.

## Install

You need [Rust](https://rustup.rs), BlueZ, and the development files for
GTK 4.14, libadwaita 1.5 and D-Bus. On Ubuntu 24.04 and Linux Mint 22:

```sh
sudo apt install git build-essential pkg-config libgtk-4-dev libadwaita-1-dev libdbus-1-dev
git clone https://github.com/fagostini/Budkeeper.git
cd Budkeeper
./install.sh
```

This installs for the current user and starts Budkeeper at login. To update,
run `git pull` and then `./install.sh` again.

GNOME needs an extension to show tray icons.

## Command line

| Command | What it does |
|---|---|
| `budkeeper status` | Show battery, noise mode and equalizer |
| `budkeeper mode transparency` | Pick a noise mode: `anc`, `wind`, `transparency` or `off` |
| `budkeeper strength low` | Set transparency strength: `low`, `medium` or `high` |
| `budkeeper cycle` | Switch to the next noise mode |
| `budkeeper touch off` | Turn touch controls on or off |
| `budkeeper preset apply "Bass boost"` | Apply a saved equalizer preset |
| `budkeeper watch` | Print changes as they happen |

Bind `budkeeper cycle` to a keyboard shortcut to switch noise modes with one
key. `budkeeper --help` lists every command.

## Known issues

- The earbuds briefly lost their Bluetooth connection a few times during
  development, mostly while sending many test commands quickly or updating
  Budkeeper. They reconnected by themselves. The cause is unknown.
- The MOMENTUM Sport turns transparency off by itself while it isn't worn.
- Version 0.1.0 only: transparency has no effect on the MOMENTUM Sport.
- Not tested yet: starting at login, Wayland, and desktops other than Cinnamon.

## Use of AI

Nearly all of the code, documentation, icon and store metadata was written by
an AI coding agent (Claude, by Anthropic), directed and tested on real
headphones by the maintainer.

## Credits

Protocol facts come from the public notes of
[sennheiser-control](https://github.com/xndbogdan/sennheiser-control),
[sennheiser-desktop-client](https://github.com/Oein/sennheiser-desktop-client),
[momentum](https://github.com/seg6/momentum) and
[android-momentum-4-widget](https://github.com/Picazsoo/android-momentum-4-widget).
No code was copied from them.

## License

[GPL-3.0-or-later](LICENSE). Not affiliated with or endorsed by Sennheiser.
