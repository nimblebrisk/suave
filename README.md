# Suave

A lightweight desktop shell for the [niri](https://github.com/YaLTeR/niri) compositor, written in Rust with GTK4.
The shell (dock, launcher, control center, notifications, on-screen display) runs in **one process**, uses
the CPU `cairo` renderer by default, and shells out to `wpctl` instead of linking an audio stack. Suave Settings
and the Suave Files, Photos and Text apps are separate programs that only run while their windows are open.

Project page: <https://github.com/nimblebrisk/suave> · Downloads: [Releases](https://github.com/nimblebrisk/suave/releases)

## Features

- **Dock** (on every screen, or one you choose): launcher button, workspaces, pinned apps, running apps with window indicators, system tray,
  status icons, clock and notification badge.
  - Left click: launch, focus, or cycle through an app's windows.
  - Middle click: open a new window.
  - Right click: window list, New Window, Pin/Unpin, Close.
  - **Workspaces**: a dot for each of niri's workspaces on that screen (long for the current one, solid
    when it has windows, red when an app wants attention). Click one to go there, or scroll over them.
  - **Calendar**: click the clock for a month calendar with your events. Type "14:30 Dentist" to add one,
    choose a daily, weekly, monthly or yearly repeat, and edit or remove events you created. Add online
    calendars (Google, Outlook, Nextcloud, …: paste their secret iCal address) and `.ics` files in
    Settings → Date & Language. Online calendars are only read, and refreshed hourly. A reminder appears
    10 minutes before an event.
  - **Hide automatically** (off by default): windows get the whole screen and the dock comes back when
    you push the pointer against that edge. It stays put over an empty workspace and while a menu or
    the control center is open.
- **Status at a glance**: network, Bluetooth, volume and battery icons next to the clock; hover for details
  (network name, connected devices, time left on battery). They follow the system's change signals
  instead of checking over and over. A notification warns at 10% battery, and again at 5%.
- **System tray**: icons that apps like Discord, Steam, Nextcloud or VPN clients add while running. Left
  click opens the app (or its menu), right click shows its menu in Suave's style, middle click does the
  app's second action. Works with apps using either StatusNotifierItem or libappindicator.
- **App launcher**: searchable grid of installed apps. Type to search, Enter to launch the top match, Esc to close.
  Right-click an app to pin it. It also does sums and conversions (`18*7`, `5 km in miles`,
  `70 f in c`; Enter copies the answer), finds files in your home folder, and runs commands such as
  lock, restart, record or printers.
- **Emoji picker**: Super+Alt+E. Search or browse, and the emoji is typed where you were (and copied).
- **Screen recording**: Super+Alt+R, or Record Area / Record Screen in the control center. A red button
  with the running time in the dock stops it. Videos go to `~/Videos/Recordings`; Settings → Sound picks
  whether they include system sound, the microphone or none.
- **Privacy indicators**: the dock shows when an app is using the microphone or camera, or the screen is
  being shared.
- **USB drives**: plugging one in offers Open and Eject.
- **Control center**: quick toggles for Wi-Fi, Bluetooth, Night Light and the power mode (right-click one for
  its settings page), media controls, volume (with mute), a sound device chooser (the arrow next to the
  volume), microphone volume and mute, screen brightness (laptops), screenshot buttons (area, screen,
  window), Keep Awake (no screen-off or sleep until you switch it back or log out), Do Not Disturb, notification history, and buttons for clipboard history, Settings and power.
- **Media controls**: the song or video playing in any app that supports MPRIS (Spotify, Firefox,
  Chromium, VLC, mpv with mpris, …), with cover art, play/pause, previous/next and a seek bar. With
  several players, click the player's name to switch. The media keys work without playerctl, and the
  lock screen shows a small version so you can pause or skip without unlocking.
- **Screenshots**: taken by niri (saved to its screenshot folder, `~/Pictures/Screenshots` by default, and
  copied to the clipboard). A notification shows a preview; click it to open the picture, or choose
  Show in Folder. Print, Ctrl+Print and Alt+Print keep working as usual.
- **Clipboard history** (off by default; needs `wl-clipboard`): Super+Alt+V shows the last 50 things you
  copied, text and images. Type to search, Enter puts the selected one back on the clipboard (then
  paste as usual), Delete forgets it. Copies are kept only in memory (`$XDG_RUNTIME_DIR`) and forgotten
  at log out or when you turn the feature off; copies that password managers mark as secret are skipped.
- **Password dialog**: when something needs an administrator password (changing the time zone, GParted,
  system services), Suave asks for it. It is a polkit authentication agent; polkit's own helper checks
  the password. If another agent is already running, Suave leaves it to that one.
- **Update notices** (needs `pacman-contrib`): once a day Suave checks for package updates and, if there
  are some, shows a notification and an Update button that runs `sudo pacman -Syu` in your terminal.
  Nothing is installed by itself. Turn it off in Settings → About.
- **Welcome**: on first run, a few steps for network, appearance, default apps and time.
- **Power menu**: Lock, Suspend, Log Out, Restart and Shut Down as large buttons over the dimmed screen.
  Open it with Ctrl+Alt+Delete or the power button in the control center. Log Out, Restart and Shut Down
  ask for a second click; Esc closes the menu.
- **Notification daemon**: implements `org.freedesktop.Notifications` with popups, actions and history.
  Popups are held back while something is full screen or the screen is shared or recorded (they're still
  listed in the control center; urgent ones show anyway).
- **Wi-Fi and Bluetooth prompts**: asks for a new or changed Wi-Fi password, and to confirm Bluetooth
  pairing codes, even when Settings is closed.
- **On-screen display**: a small volume/brightness/microphone indicator when you press those keys.
- **Lock screen**: clock, date and password over your desktop background, on every screen. Super+Alt+L
  locks; it also locks when the screen turns off after being idle and before the computer sleeps (both can
  be switched off). It uses Wayland's secure session lock, so if Suave ever crashes, niri keeps the screen
  covered, and the restarted shell puts the lock screen back. Passwords are checked with PAM, like logging in.
- **Suave Settings** (`suave-settings`, also in the launcher):
  - **Display & Appearance**: resolution, refresh rate, scale, rotation and position of each screen (with a
    15-second "keep these settings?" safety check), desktop background (color or picture), night light,
    dock position, size and contents (workspaces, auto-hide), and the color wheel for text, accent and
    menu colors.
  - **Input Devices**: keyboard layouts and how to switch between them, key repeat, Num Lock, touchpad
    (tap to click, tap and drag, natural scrolling, disable while typing, scroll and click methods, speed),
    mouse (natural scrolling, left-handed, speed, acceleration), the hot corner and clipboard history.
  - **Sound**: output device (speakers, headphones, HDMI) and microphone, with their volume and mute.
  - **Power & Hardware**: battery status, power mode (Power Saver / Balanced / Performance), turning the
    screen off and sleeping when idle, when the screen locks (and whether it shows media controls), what closing the lid does (on battery and plugged in), and the
    on-screen display for volume and brightness keys. Where the battery supports it, charging can stop at 80%
    to make it last longer (needs the same helper as Performance mode). Performance mode is offered on every computer: where
    power-profiles-daemon has none (it only offers one when the hardware has a driver for it), Suave sets
    the CPU to full speed itself. That part needs the Arch package or `sudo ./install.sh --system`.
  - **Network & Connectivity**: Wi-Fi (scan, connect with a password, hidden networks, forget), Ethernet,
    and Bluetooth (search, pair, connect, remove).
  - **Advanced Performance**: options that make Suave faster on some computers but not others, such as
    drawing Suave Settings, Files or Photos with the graphics card (smoother scrolling; off by default).
  - **Printers**: see, add, test and remove printers that need no driver (nearly all recent ones),
    choose the default and cancel stuck jobs.
  - **Default Apps**: web browser, email, file manager, pictures, text, PDF, video, music, archives and
    terminal.
  - **Date & Language**: 12 or 24-hour clock, time zone, automatic time and system language.
  - **Keyboard Shortcuts**: every niri shortcut in one searchable list; move or turn off any of them and
    add your own. Your `config.kdl` isn't edited: changes go into `suave.kdl`.
  - **Accessibility**: text size, pointer size, high contrast and reduced motion.
  - **About**: the computer, processor, memory, graphics, disks and versions. **System Check** lists
    anything missing or switched off, with buttons to install it or turn it on, and **Your Setup** saves
    your settings, pins, shortcuts and calendar to one file to use on another computer.
- **Suave Files** (`suave-files`, "Files" in the launcher): a fast file manager.
  - Grid with picture previews, or a list with size and date columns; sort by name (numbers in natural
    order), size, date or type; hidden files on Ctrl+H; Ctrl+scroll or Ctrl+plus/minus for bigger icons.
  - A path bar you can click or type in (Ctrl+L, with Tab completion), back/forward (also the mouse's side
    buttons), a sidebar with your folders, bookmarks (Ctrl+D), Trash and drives.
  - Search as you type, through the folder and all folders inside it.
  - Tabs (Ctrl+T, Ctrl+W, Ctrl+Tab; middle-click a folder), a Recent list, and Compress / Extract Here
    for zip, tar and other archives.
  - Copy, cut and paste (also with other apps, and pasting a copied picture saves it as a file), drag and
    drop, rename (F2), new folder, Move to Trash with Undo (Ctrl+Z also undoes moves, renames and new
    folders), restore from and empty the Trash. Long copies show progress and can be stopped, and name
    clashes ask whether to replace, merge, skip or keep both.
  - USB sticks and other drives: open (mount) with a click, encrypted drives ask for their passphrase,
    and a Safely Remove button. Needs `udisks2`.
  - Opens files in their default app, offers "Open With" with a search and an "always use" option, asks
    before running programs and scripts, and Properties shows size, dates, permissions and free space.
  - Made for slow computers: folders are read in the background and sorted once, only the items on
    screen get drawn, and picture previews are made in the background (one or two at a time) and kept
    in the standard thumbnail cache that other apps share.
- **Suave Photos** (`suave-photos`): step through the pictures in a folder, zoom around the pointer, drag
  to pan, turn, full screen (F11), copy, move to Trash and set as the background. Photos are upright as
  the camera intended, decoded at screen size, and the next one is read ahead. Turning is for viewing
  only; the file isn't changed. Animated GIFs show their first frame.
- **Suave Text** (`suave-text`): a quick editor for notes and config files with line numbers, find and
  replace, undo, and a warning if another program changed the file. It detects Rust, C/C++, Python,
  JavaScript, TypeScript, HTML, CSS, JSON, TOML, Markdown and Shell by file extension; choose another
  mode or Plain text from the status bar.

## Install

Suave targets up-to-date Arch Linux (and Arch-based distros) on x86_64, running niri.
Download the files from the [latest release](https://github.com/nimblebrisk/suave/releases/latest), then pick one:

### 1. Prebuilt Arch package (recommended, no compiling)

```sh
  sudo pacman -U suave-0.8.0-x86_64.pkg.tar.zst
```

pacman also installs everything Suave works with: niri, Xwayland support, the desktop portals and
keyring, emoji and international fonts, Firefox, the Papers PDF viewer, the mpv video
player, the Amberol music player, and the tools behind sound, networking, Bluetooth, power,
printing, screenshots, clipboard, recording and drives. (The international font is large.) Remove Suave
later with `sudo pacman -R suave`.

Some of those are services that have to be switched on once. Open **Settings → About → System Check**
and press Turn On, or:

```sh
sudo systemctl enable --now NetworkManager bluetooth power-profiles-daemon cups avahi-daemon
```

Only one network manager should run: if you use `iwd` or `systemd-networkd` on its own, leave
NetworkManager off or switch to it first. `power-profiles-daemon` conflicts with TLP: if you use TLP,
turn it off before installing.

#### Updates

Turn on **Settings → About → New versions of Suave** (also offered on first run). New releases then
arrive with your normal system updates, including from the Update button in Suave's notice; nothing
is installed without you. It adds this to `/etc/pacman.conf`, which you can also do by hand, and
delete again to stop:

```ini
[suave]
SigLevel = Optional TrustAll
Server = https://github.com/nimblebrisk/suave/releases/latest/download
```

The packages aren't signed, so this trusts whatever the project's GitHub releases contain, the same
as downloading them yourself.

### 2. Prebuilt tarball

```sh
tar xf suave-0.8.0-x86_64.tar.gz
cd suave-0.8.0-x86_64
./install.sh              # just for you, into ~/.local (no root)
sudo ./install.sh --system  # or for everyone, into /usr/local
```

`install.sh` lists any of those programs that are missing and offers to install them with pacman.
`./uninstall.sh` (or `sudo ./uninstall.sh --system`) removes it again.

The system-wide install also adds the small helper behind Performance mode
(`/usr/local/lib/suave/suave-power-helper`) and its polkit rule
(`/usr/share/polkit-1/actions/io.github.nimblebrisk.Suave.local.policy`). A per-user install
can't: the helper runs as root, so it must be somewhere only root can change.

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
    Mod+S { spawn "suave" "settings"; }
    Super+Alt+V { spawn "suave" "clipboard"; }
    Super+Alt+E { spawn "suave" "emoji"; }
    Super+Alt+R { spawn "suave" "record"; }
    // Replace niri's own lines for these keys with:
    Super+Alt+L { spawn "suave" "lock"; }
    Ctrl+Alt+Delete { spawn "suave" "power-menu"; }
    XF86AudioPlay allow-when-locked=true { spawn "suave" "media" "play-pause"; }
    XF86AudioNext allow-when-locked=true { spawn "suave" "media" "next"; }
    XF86AudioPrev allow-when-locked=true { spawn "suave" "media" "previous"; }
    XF86AudioMicMute allow-when-locked=true { spawn "suave" "mic" "mute"; }
}
```

The key bindings are useful with either option. Stop any other bar or notification daemon
(waybar, mako, dunst, another shell) so they don't overlap.

## How Suave Settings changes niri's config

Most settings are Suave's own and are saved in `~/.config/suave/config.toml`. Display, input and
keyboard settings belong to niri, so Suave Settings writes them to its own file,
`~/.config/niri/suave.kdl`, which niri loads and applies right away.

Nothing in niri's config changes until you press **Connect** on the Display or Input page. That:

1. saves a backup as `~/.config/niri/config.kdl.suave-backup`;
2. adds `include "suave.kdl"` at the end of `config.kdl`;
3. switches off the on/off options Suave now manages (such as `tap` or `natural-scroll`) by putting
   KDL's comment marker `/-` in front of them, and sets the same values in `suave.kdl`, so nothing
   changes in how your machine behaves. (niri can't turn such an option back off from an included
   file, so it has to live in one place.)

Every file is checked with `niri validate` before it's saved. Anything you write in `config.kdl` above the
include line still works; settings made in Suave Settings win over it. Once connected, `suave.kdl` also
sends the volume, brightness, media and microphone keys, Super+Alt+V, E and R and the lid switch to Suave.

## Resource use

Measured with the default `cairo` renderer: about 17 MB of private memory at startup
(35 MB including its share of system libraries), and about 28 MB after every panel has been used.
An open panel briefly uses more for its drawing buffers; that memory is released when it closes.
CPU use is zero when idle: the dock updates only when niri reports window or workspace changes, the
clock wakes once a minute, and media players are followed through their change signals (the seek bar
only moves while the control center is open). Suave Settings is a separate program that uses nothing
once you close it. The background, night light, idle and clipboard helpers (`swaybg`, `wlsunset`,
`swayidle`, `wl-paste`) only run while those features are in use; with clipboard history on, each copy
runs the tiny `suave-clipboard` program (no GTK) for a millisecond or two.

Suave Files, with its window open on the home folder, uses about 19 MB of private memory (40 MB including
its share of system libraries); a folder of 10,000 files adds about 25 MB while it's open.

## Commands

```
suave                      start the shell
suave launcher             toggle the app launcher
suave control-center       toggle the control center
suave settings [PAGE]      open Suave Settings (PAGE: display, input, sound, power, network, apps, date,
                           shortcuts, accessibility, printers, advanced or about)
suave volume up|down|mute  change the volume and show it on screen
suave mic mute             mute or unmute the microphone
suave media play-pause|next|previous|stop
                           control the music or video that's playing
suave screenshot area|screen|window
                           take a screenshot (saved and copied to the clipboard)
suave clipboard            show the clipboard history
suave emoji                open the emoji picker
suave record [screen|area|stop]
                           start or stop a screen recording
suave suspend              lock (if set to) and sleep
suave brightness up|down   change the brightness and show it on screen
suave lid close|open       run the lid-close action (niri runs these)
suave lock                 lock the screen (returns once it's locked)
suave power-menu           show the power menu (lock, suspend, log out, restart, shut down)
suave quit                 stop the shell
suave --version            print the version
suave-settings [PAGE]      Suave Settings on its own
suave-files [FOLDER|FILE...]
                           open folders in Suave Files (a file opens its folder with it selected)
suave-files --select FILE...
                           open the files' folder with them selected
suave-photos [PICTURE...]  view pictures
suave-text [FILE...]       edit text files
```

### Make Suave Files the default file manager

Other apps open folders with the default app for `inode/directory`. To make that Suave Files:

```
xdg-mime default io.github.nimblebrisk.Suave.Files.desktop inode/directory
```

The shell also answers other apps' "Show in folder" requests (the `org.freedesktop.FileManager1`
D-Bus service, used by browsers for downloads) with Suave Files, unless another file manager such as
Nautilus, Thunar or Dolphin is installed and provides it.

## Configuration

Use Suave Settings for everything below. `~/.config/suave/config.toml` is created on first run, and the
shell picks up changes to it immediately, so you can also edit it by hand. The main parts:

```toml
renderer = "cairo"          # "cairo" (lightest), "gl", "vulkan" or "auto"
settings_gpu = false        # draw Suave Settings with the graphics card (GL)
files_gpu = false           # draw Suave Files and Photos with the graphics card (GL)
terminal = ""               # desktop file of the preferred terminal; empty picks one
skip_update_check = false   # true: don't look for updates once a day
skip_wifi_repair = false    # true: leave Wi-Fi alone after sleep
recording_sound = "none"    # "none", "system" or "microphone"
pinned = ["firefox.desktop", "foot.desktop"]

[colors]
text = "#e6e7ee"
accent = "#7aa2f7"
background = "#1c1d24"

[dock]
position = "bottom"         # "bottom", "left", "right" or "top"
icon_size = 40
show_clock = true
clock_format = "%H:%M"      # "%l:%M %p" for 12-hour
show_status = true          # network, Bluetooth, volume and battery icons
show_tray = true            # the system tray
show_workspaces = true      # workspace dots
screen = ""                 # "" = every screen, or a name such as "HDMI-A-1"
auto_hide = false           # hide while windows are open; push the pointer to the edge to show it

[notifications]
timeout_ms = 5000
max_history = 50
do_not_disturb = false
quiet_when_busy = true      # no popups while full screen, sharing or recording

[calendar]
urls = []                   # online calendars (iCal addresses)
remind_minutes = 10         # 0 = no reminders

[background]
mode = "color"              # or "image"
color = "#2b2d3a"
image = ""                  # full path to a picture
fit = "fill"                # "fill", "fit", "center", "stretch" or "tile"

[night_light]
enabled = false
temperature = 4000          # Kelvin; lower is warmer
schedule = "custom"         # or "always"
start = "20:00"
end = "07:00"

[idle]
screen_off_minutes = 5      # 0 = never
suspend_minutes = 0

[lid]
on_battery = "suspend"      # "suspend", "hibernate", "screen-off" or "nothing"
on_ac = "suspend"

[lock]
on_screen_off = true        # lock when the screen turns off (idle, or the lid's screen-off action)
on_sleep = true             # lock before suspending or hibernating
show_media = true           # media controls on the lock screen

[clipboard]
enabled = false             # clipboard history (Super+Alt+V); needs wl-clipboard
max_items = 50

[power]
cpu_performance = false     # Suave's own Performance mode; set again at every login
# charge_limit = 80         # stop charging the battery here

[osd]
enabled = true
position = "bottom"         # "bottom", "center" or "top"
timeout_ms = 1500
volume_step = 5
brightness_step = 5
```

The `[niri...]` sections hold the display and input settings Suave Settings writes to `suave.kdl`.

## Troubleshooting

- **See what Suave is doing:** if you use the service, run `journalctl --user -u suave -b`.
  Otherwise stop it (`suave quit`) and run `suave` in a terminal to see its messages.
- **"Another notification daemon is running"** in the control center: stop mako, dunst or the other
  shell, then restart Suave.
- **No brightness slider:** the machine has no `/sys/class/backlight` device (normal on desktops).
- **Volume shows "—":** `wpctl` (wireplumber) is missing or PipeWire isn't running.
- **No media controls:** they appear only while an app that supports MPRIS is open (mpv does through
  `mpv-mpris`, which Suave installs). Browsers show controls for sites that use the Media Session API (most video and music sites).
- **Clipboard history stays empty:** check that it's turned on (Settings → Input Devices) and that
  `wl-clipboard` is installed. Copies from apps that clear the clipboard on exit (some password
  managers) are skipped on purpose.
- **Media keys still use playerctl / mic key does nothing:** connect Suave Settings to niri's config
  (Display or Input page), or add the lines from "Start it with niri" yourself.
- **Reset settings:** delete `~/.config/suave/config.toml`.
- **Undo "Connect" in Suave Settings:** copy `~/.config/niri/config.kdl.suave-backup` back over
  `config.kdl`, then delete `~/.config/niri/suave.kdl`.
- **A display setting made the screen unusable:** wait 15 seconds without pressing anything and the old
  settings come back. If they don't, switch to a text console (Ctrl+Alt+F2), log in and delete the
  `output` sections from `~/.config/niri/suave.kdl`; niri applies that right away.
- **No background, night light or screen timeout:** Suave Settings shows a warning when `swaybg`,
  `wlsunset` or `swayidle` is missing; install it and the feature starts.
- **The screen stays dark red after a crash while locked:** niri keeps a locked screen covered when the
  lock screen stops. If Suave runs as a service it restarts and shows the lock screen again within a few
  seconds. If it was started by niri's `spawn-at-startup`, switch to a text console (Ctrl+Alt+F2), log in
  and run `NIRI_SOCKET=$(ls /run/user/$(id -u)/niri.*.sock) niri msg action spawn -- suave`, then switch
  back (Ctrl+Alt+F1 or F7) and unlock.
- **Super+Alt+L still starts swaylock, or Ctrl+Alt+Delete quits niri at once:** you haven't connected
  Suave Settings to niri's config; replace those lines in `~/.config/niri/config.kdl` with the ones in
  `niri-example.kdl`.
- **An app's tray icon is missing:** most apps show their icon again when Suave starts, but some only
  after they're restarted. Apps that only support the old X11 tray (XEmbed) can't show icons on Wayland.
- **Something doesn't work at all:** look at Settings → About → System Check first.
- **A printer isn't found:** `cups` and `avahi-daemon` need to be running (System Check → Turn On). Older
  printers may need their maker's driver.
- **Saved passwords are asked for again after every login:** your login manager must unlock the keyring
  (most do; a plain console login may not).
- **No password dialog appears:** only one authentication agent can run per session. If another desktop's
  agent (e.g. `polkit-gnome`) starts first, it is used instead.
- **Wi-Fi says connected but nothing loads after waking:** some drivers come back from sleep broken.
  Suave tests the connection after waking and turns Wi-Fi off and on if it fails (Settings → Network).
  `journalctl -b -u NetworkManager` and `journalctl -b -k` show what the driver did.
- **No Wi-Fi, Bluetooth or battery icon:** each shows only when NetworkManager, BlueZ or UPower is
  running, and the battery only on machines that have one.
- **Performance button greyed out:** the note under it says why: Suave is installed per user (use the
  Arch package or `sudo ./install.sh --system`), polkit is missing, or the CPU driver doesn't let the
  system change its speed (some virtual machines).
- **Suave Settings shows glitches after turning on "Draw with the graphics card":** turn it off again,
  or set `settings_gpu = false` in `~/.config/suave/config.toml`.
- **No drives in Suave Files' sidebar:** install `udisks2` (`sudo pacman -S udisks2`). Your own folders,
  bookmarks and Trash work without it.
- **Folders open in another file manager:** see "Make Suave Files the default file manager" above.
- **Wi-Fi network with a username (WPA-Enterprise, eduroam):** not supported in Suave Settings yet; use
  `nmtui` once, and Suave Settings can connect to it afterwards.

## Building release artifacts

```sh
./scripts/dist.sh
```

This writes the source tarball, the binary tarball, the Arch package, the `PKGBUILD`/`.SRCINFO` and
`suave.db` (the package repository behind updates) and
`SHA256SUMS` to `dist/`. It always compiles for a generic CPU, even on a machine whose
`makepkg.conf` uses `-march=native`. It installs nothing on the build machine.

To publish a release, create the GitHub release `v<version>` (e.g. `v0.8.0`) and attach every file
from `dist/`. The `PKGBUILD` downloads the source tarball from that release, so attach it unchanged.
Publish it as the latest release, **not** as a pre-release, and always with `suave.db` and the
package: computers with updates turned on read both from the latest release.

### Signing release artifacts

`scripts/sign-release.sh` signs `SHA256SUMS`, `suave.db` and the Arch package with the GPG key named
by `SUAVE_SIGNING_KEY`. Keep the private key outside this repository. `scripts/dist.sh` signs
automatically when that variable is set. Suave pins this release key's fingerprint and its Arch
package includes the public key; opting into updates imports that key and requires signatures on both
the repository database and packages. Before relying on the key, compare its fingerprint through an
authenticated channel:

```text
D882 1235 7D50 42D6 D7A1 E5C2 95E7 8EFE 89B6 1E73
```

This key expires on 2028-12-19; publish a replacement and update the pinned fingerprint before then.

## License

Suave is free software: you can redistribute it and/or modify it under the terms of the
GNU General Public License as published by the Free Software Foundation, either version 3 of the
License, or (at your option) any later version. See [LICENSE](LICENSE).
