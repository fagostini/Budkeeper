# Budkeeper

Control Sennheiser headphones from Linux: battery, noise cancelling,
transparency, wind noise reduction and equalizer, without a phone.

There is a window, a tray icon and a command line (`budkeeper --help`).
Bind `budkeeper cycle` to a keyboard shortcut to switch noise modes.

## Supported headphones

| Model | Status |
|---|---|
| MOMENTUM Sport | Tested, firmware 3.18.51 |
| MOMENTUM 4, ACCENTUM, ACCENTUM Plus | Same protocol, untested. Reports welcome |

Settings are confirmed by reading them back from the headphones.

## Known issues

- The earbuds briefly lost their Bluetooth connection three times during
  development, while sending many test commands or updating Budkeeper. They
  reconnected by themselves. The cause is unknown.
- On the MOMENTUM Sport, wind noise reduction is stored correctly, but nobody
  has confirmed by ear that it makes a difference.
- Version 0.1.0 only: transparency has no effect on the MOMENTUM Sport.
- Not tested yet: changing modes by touch on the earbuds, using Sennheiser's
  phone app at the same time, starting at login, Wayland, and desktops other
  than Cinnamon.

## Install

Needs Rust, BlueZ and the GTK 4.14, libadwaita 1.5 and D-Bus development
files. On Ubuntu 24.04 and Linux Mint 22:

    sudo apt install libgtk-4-dev libadwaita-1-dev libdbus-1-dev
    ./install.sh

This installs for the current user and starts Budkeeper at login. Run it again
to update. GNOME needs an extension to show tray icons.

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

Not affiliated with or endorsed by Sennheiser. Licensed under GPL-3.0-or-later.
