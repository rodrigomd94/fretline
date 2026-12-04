# Boot-to-Game Raspberry Pi Arcade Appliance

Because Fretline needs only a Linux TTY, `/dev/input/jsN`, and `ffplay` (ALSA),
you can turn a Raspberry Pi (Pi 4B, Pi 5, or Pi Zero 2 W running **64-bit
Raspberry Pi OS Lite**) into a dedicated plug-and-play rhythm box with **no
desktop environment (no X11/Wayland)** and ~20 MB idle RAM.

## 1. Install dependencies & Fretline

```sh
sudo apt update
sudo apt install -y ffmpeg curl
```

Download the `aarch64-unknown-linux-gnu` archive from [GitHub Releases](https://github.com/rodrigomd94/fretline/releases),
or build from source (`cargo install --locked --path .`), and place `fretline`
in `/usr/local/bin/fretline`.

Test manually on `tty1` with your guitar plugged in and songs synced (or a
[song server](../server/README.md) configured):

```sh
fretline browse "/home/pi/songs"
# or: fretline server http://192.168.1.20:8787 && fretline browse
```

## 2. Optional: crisp console font

The Linux framebuffer console (`fbcon`) renders Unicode box-drawing and block
glyphs best with Terminus or Lat15:

```sh
sudo dpkg-reconfigure console-setup
# Choose: UTF-8 -> Combined - Latin -> Terminus -> 16x32 (for 1080p TVs)
```

## 3. Auto-login `tty1` and launch Fretline on boot

Create a systemd drop-in for `getty@tty1` (replace `pi` with your username):

```sh
sudo mkdir -p /etc/systemd/system/getty@tty1.service.d
sudo tee /etc/systemd/system/getty@tty1.service.d/autologin.conf <<'EOF'
[Service]
ExecStart=
ExecStart=-/sbin/agetty --autologin pi --noclear %I $TERM
EOF
sudo systemctl daemon-reload
```

Then append a `tty1`-only launch block to `~/.profile` (so SSH logins still
give you a normal shell):

```sh
if [ "$(tty)" = "/dev/tty1" ] && command -v fretline >/dev/null; then
    export TERM=xterm-256color
    exec fretline browse
fi
```

Reboot (`sudo reboot`): the Pi boots straight into your Fretline song library on
the TV in a few seconds. Press `Esc` or `Ctrl+C` (or `Ctrl+Alt+F2`) anytime to
return to a console shell.

## 4. Tips for low-RAM boards (Pi Zero 2 W)

- Run **Settings → Refresh rate** at `30 FPS` or `45 FPS` if your TV/console
  feels smoother there.
- Keep your songs on a separate machine using [fretline-server](../server/README.md)
  to save SD card space and offload multi-stem mixing.
- Use wired audio (HDMI or USB DAC) and run `fretline calibrate` once on the
  target TV/speaker setup.
