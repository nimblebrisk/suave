# Suave

A lightweight desktop shell for the [niri](https://github.com/YaLTeR/niri) compositor, written in Rust with GTK4.
Everything (dock, launcher, control center, notifications, settings) runs in **one process**, uses the CPU
`cairo` renderer by default, and shells out to `wpctl` instead of linking an audio stack.

Project page: <https://github.com/nimblebrisk/suave> · Downloads: [Releases](https://github.com/nimblebrisk/suave/releases)

## Features

- **Dock**: launcher button, pinned apps, running apps with window indicators, clock and notification badge.
  - Left click: launch, focus, or cycle through an app's windows.
  - Middle click: open a new window.
  - Right click: window list, New Window, Pin/Unpin, Close.
- **App launcher**: searchable grid of installed apps. Type to search, Enter to launch the top match, Esc to close.
  Right-click an app to pin it.
- **Control center**: volume (with mute), screen brightness (laptops), Do Not Disturb, and notification history.
- **Notification daemon**: implements `org.freedesktop.Notifications` with popups, actions and history.
- **Appearance**: color wheel for text, accent and menu colors, with live preview.

## Install

Suave targets up-to-date Arch Linux (and Arch-based distros) on x86_64, running niri.
Download the files from the [latest release](https://github.com/nimblebrisk/suave/releases/latest), then pick one:

### 1. Prebuilt Arch package (recommended, no compiling)

```sh
sudo pacman -U suave-0.1.0-1-x86_64.pkg.tar.zst
```

pacman installs the dependencies (`gtk4`, `gtk4-layer-shell`, `wireplumber`) automatically.
Remove it later with `sudo pacman -R suave`.

### 2. Prebuilt tarball

```sh
tar xf suave-0.1.0-x86_64.tar.gz
cd suave-0.1.0-x86_64
./install.sh              # just for you, into ~/.local (no root)
sudo ./install.sh --system  # or for everyone, into /usr/local
```

Install the dependencies first: `sudo pacman -S --needed gtk4 gtk4-layer-shell wireplumber`.
`./uninstall.sh` (or `sudo ./uninstall.sh --system`) removes it again.

niri can only start programs that are on its PATH. With a stock Arch login that is
`/usr/local/sbin:/usr/local/bin:/usr/bin`, which does not include `~/.local/bin`. A per-user install
therefore writes the full path (e.g. `/home/you/.local/bin/suave`) into its systemd service and into
the niri snippet it prints, so both work without changing your PATH.

### 3. Build from source

Download only the `PKGBUILD` from the release into an empty folder, then:

```sh
makepkg -si
```

It downloads the source from the GitHub release, checks it, builds and installs.

Building Rust code takes a while on old hardware. Building once on a faster machine and
copying the package over is usually quicker.

The prebuilt binaries are compiled for generic x86-64, so they run on any 64-bit Intel/AMD CPU,
including ones without AVX. They need an up-to-date Arch system (glibc 2.39 or newer).

## Start it with niri

Either enable the systemd user service (works with `niri-session`):

```sh
systemctl --user enable --now suave.service
```

or add this to `~/.config/niri/config.kdl` (also in `/usr/share/doc/suave/niri-example.kdl`;
per-user installs print a version with the full path instead):

```kdl
spawn-at-startup "suave"

binds {
    Mod+D { spawn "suave" "launcher"; }
    Mod+N { spawn "suave" "control-center"; }
}
```

The key bindings are useful with either option. Stop any other bar or notification daemon
(waybar, mako, dunst, another shell) so they don't overlap.

## Resource use

Measured with the default `cairo` renderer: about 17 MB of private memory at startup
(35 MB including its share of system libraries), and about 28 MB after every panel has been used.
An open panel briefly uses more for its drawing buffers; that memory is released when it closes.
CPU use is zero when idle: the dock updates only when niri reports window changes, and the clock
wakes once a minute.

## Commands

```
suave                  start the shell
suave launcher         toggle the app launcher
suave control-center   toggle the control center
suave settings         open appearance settings
suave quit             stop the shell
suave --version        print the version
```

## Configuration

`~/.config/suave/config.toml` is created on first run:

```toml
renderer = "cairo"          # "cairo" (lightest), "gl", "vulkan" or "auto"
pinned = ["firefox.desktop", "foot.desktop"]

[colors]
text = "#e6e7ee"
accent = "#7aa2f7"
background = "#1c1d24"

[dock]
icon_size = 40
show_clock = true
clock_format = "%H:%M"      # "%l:%M %p" for 12-hour

[notifications]
timeout_ms = 5000
max_history = 50
do_not_disturb = false
```

## Troubleshooting

- **See what Suave is doing:** if you use the service, run `journalctl --user -u suave -b`.
  Otherwise stop it (`suave quit`) and run `suave` in a terminal to see its messages.
- **"Another notification daemon is running"** in the control center: stop mako, dunst or the other
  shell, then restart Suave.
- **No brightness slider:** the machine has no `/sys/class/backlight` device (normal on desktops).
- **Volume shows "—":** `wpctl` (wireplumber) is missing or PipeWire isn't running.
- **Reset settings:** delete `~/.config/suave/config.toml`.

## Building release artifacts

```sh
./scripts/dist.sh
```

This writes the source tarball, the binary tarball, the Arch package, the `PKGBUILD`/`.SRCINFO` and
`SHA256SUMS` to `dist/`. It always compiles for a generic CPU, even on a machine whose
`makepkg.conf` uses `-march=native`. It installs nothing on the build machine.

To publish a release, create the GitHub release `v<version>` (e.g. `v0.1.0`) and attach every file
from `dist/`. The `PKGBUILD` downloads the source tarball from that release, so attach it unchanged.

## License

Suave is free software: you can redistribute it and/or modify it under the terms of the
GNU General Public License as published by the Free Software Foundation, either version 3 of the
License, or (at your option) any later version. See [LICENSE](LICENSE).
