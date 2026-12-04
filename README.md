# Fretline

Play five-fret rhythm guitar in a Linux or macOS terminal. Point Fretline at your
unpacked Clone Hero or YARG songs and play with a keyboard or guitar controller.
Play solo, or bring a friend: you can take lead on Expert while they play bass
on Easy, as long as the song includes both tracks.

<p align="center">
  <img src="docs/media/gameplay.gif" alt="Fretline terminal gameplay showing smooth scrolling, Braille hit flames, Star Power, YARG timing gauge, and animated Rock and Multiplier HUD" width="840" />
</p>

## Highlights

- **Smooth terminal highway:** Sub-row half-block scrolling (`▀`/`▄`) across strums, white-core HOPOs, taps, and open notes, with YARG-inspired Braille hit flame plumes, white-hot `ON TIME` impacts, live sustain fire collars, 5-lane open-note shockwaves, and steady crimson miss feedback.
- **Responsive HUD & live audio visualizer:** Vertically centered 80-step eighth-block Rock meter, live `PB +/-` ghost pace delta, multiplier tier-up/milestone/break effects, real-time 8-band right-side `AUDIO EQ` spectrum visualizer, centered early/late millisecond timing gauge, and themed Pause & Song Results cards with timing offset histograms and one-key weakest-section practice jump.
- **Per-instrument stem muting & live whammy DSP:** Native low-latency PipeWire/PulseAudio & ALSA stem mixer smoothly mutes your instrument track (`guitar`, `bass`, or `rhythm`) on misses, adds subtle muted-string miss SFX, and bends stem pitch live when whammying held sustains.
- **Practice mode, setlists & library previews:** Pitch-preserving slow-down (`50%`–`100%` via `--speed` or pause menu), chart `[Events]` / MIDI section picker, soft faded **library audio previews**, queued & random 5-song **Setlists** with cumulative results cards, and switchable **local player profiles**.
- **5 built-in themes:** `Default`, `CRT Green`, `Amber Monochrome`, `Synthwave`, and `Stealth (htop)` — cycle anytime with **V** in the library or pause menu, or via `--theme`.
- **Couch co-op, 1v1 Battle & interactive attach:** Split-screen Co-op Band or **1v1 Score Battle** (with live tug-of-war lead bar), or pop P2 onto a second monitor or SSH/LAN terminal with `fretline attach --player 2` (add `--play` to send P2's keyboard or guitar input back to the host).
- **Multi-library, favorites & server combining:** Manage multiple local song folders and combine them with a remote song server in Settings (`F2`), with `[LOC]` / `[SRV]` badges, favorites (`F6`), random song (`F5`), and sort cycling (`F7`).
- **Terminal-native extras:** Half-block album art in the library, asciinema v2 `.cast` replay recording (`--record`), ASCII tablature export (`fretline tab`), machine-readable `--json` output, and low-CPU Raspberry Pi support.

<table>
  <tr>
    <td align="center"><img src="docs/media/synthwave.png" alt="Synthwave theme during Star Power" width="280" /><br /><sub><b>Synthwave theme &amp; Star Power</b></sub></td>
    <td align="center"><img src="docs/media/pause.png" alt="Themed Pause menu with live progress and theme switcher" width="280" /><br /><sub><b>Pause menu &amp; mid-song theme switch</b></sub></td>
    <td align="center"><img src="docs/media/results.png" alt="Full Combo Song Results card" width="280" /><br /><sub><b>Song results &amp; Full Combo card</b></sub></td>
  </tr>
</table>

## Install

Fretline only needs `ffmpeg` (with `ffplay`) at runtime, plus `curl` if you
stream from a remote song server:

```sh
# Debian / Ubuntu / Raspberry Pi OS
sudo apt install ffmpeg curl

# macOS (Homebrew)
brew install ffmpeg
```

### Option 1: Download a prebuilt release (recommended)

Grab the latest **Linux** (`x86_64`, `aarch64` / Raspberry Pi) or **macOS**
(`aarch64` Apple Silicon, `x86_64` Intel) binary from the
[GitHub Releases](https://github.com/rodrigomd94/fretline/releases/latest) page —
no Rust toolchain required:

```sh
# Targets:
#   Linux x86-64:        x86_64-unknown-linux-gnu
#   Linux ARM64 / Pi:    aarch64-unknown-linux-gnu
#   macOS Apple Silicon: aarch64-apple-darwin
#   macOS Intel:         x86_64-apple-darwin
VERSION=v0.7.1
TARGET=x86_64-unknown-linux-gnu

curl -LO "https://github.com/rodrigomd94/fretline/releases/download/${VERSION}/fretline-${VERSION}-${TARGET}.tar.gz"
tar -xzf "fretline-${VERSION}-${TARGET}.tar.gz"
install -Dm755 fretline "$HOME/.local/bin/fretline"
```

> **macOS note:** macOS builds play via keyboard and `ffplay` (Linux-only features
> are `/dev/input/js*` guitar controllers and the native PulseAudio/ALSA stem mixer).

Prebuilt `fretline-server` binaries and `SHA256SUMS` are also attached to every
release. If `~/.local/bin` isn't on your `PATH`, add `export PATH="$HOME/.local/bin:$PATH"`
to your shell profile (or install to `/usr/local/bin/fretline` with `sudo`).

### Option 2: Build from source

You'll need a current stable [Rust toolchain](https://rustup.rs/) (1.89+) and a
C linker (`build-essential` on Debian / Raspberry Pi OS):

```sh
cargo install --locked --path .
```

If the shell can't find `fretline` after `cargo install`, add `$HOME/.cargo/bin`
to your `PATH`.

## Play your first song

Point Fretline at the folder that holds your unpacked Clone Hero / YARG songs:

```sh
fretline browse "/path/to/your/songs"
```

Fretline remembers your library path — next time, just run `fretline browse`.
**Low on disk space?** [Run a separate song server](server/README.md) and
stream tracks over HTTP instead.

1. Type part of an artist or song title to search. Use **↑/↓** (or **PgUp/PgDn**,
   **Home/End**) and **Enter** — or **strum** and the **green fret** — to select
   a song. The detail panel shows album art, charted instruments, difficulties,
   and saved personal bests.
2. Choose **Solo**, then an instrument and difficulty. You'll only see parts
   that are charted; if there's only one instrument, Fretline skips that step.
3. Hold the matching frets and strum as the notes reach the **hit line**.
   On a keyboard, **A S D F G** are the frets (green → orange) and **Space**
   strums. If your terminal doesn't report key releases, tap a fret to toggle
   it; **0** clears all frets.

Using a Santroller guitar? Connect it before opening the library. Fretline
prompts you to map its controls on first use and saves the bindings. For
Bluetooth, see [controller setup](docs/reference.md#controllers).

## Play together

Select a song and choose **Couch co-op**, or press **F4** on a highlighted song.
At the P1 prompt, **strum** to claim a guitar or press **Space** to claim the
keyboard. P2 claims a different device, then each player picks a track. You can
both play the same part. Press **F5** at the claim screen if you just connected
a mapped guitar.

One terminal of at least **72 columns × 12 rows** shows both highways. The song
plays once, either player can pause, and the results show both scores and the
band total. Co-op is no-fail and doesn't change solo records.

**Have a second monitor (or second machine)?** Once you're in couch setup, run
this in another terminal on the same machine as the same user:

```sh
fretline attach --player 2
```

Move that window to the second monitor, then **focus the original terminal** for
keyboard input (or pass `--play` to play P2 directly from the attached terminal).
Close it to bring both highways back, or re-run it to reattach mid-song (no tmux
required). You can also stream P2 over TCP/SSH with `FRETLINE_ATTACH_ADDR` — see
the [player reference](docs/reference.md).

## Useful shortcuts

| To… | Use… |
| --- | --- |
| Cycle filter (`All` / `Playable` / `Favorites`) | **F3** or **yellow** in the library |
| Jump to a random playable song | **F5** in the library |
| Toggle favorite (`★`) | **F6** in the library |
| Cycle sort (`Artist` / `Title` / `Favorites` / `Best Score`) | **F7** in the library |
| Add/remove song in Setlist queue | **F8** or **Tab** in the library |
| Play Setlist (or Random 5-Song Setlist if queue empty) | **F9** in the library |
| Clear Setlist queue | **F10** in the library |
| Open settings, profiles, libraries, or test a controller | **F2** or **blue** in the library |
| Cycle visual theme | **V** in the library or pause menu |
| Pause / slow-down / practice a section or last 10s | **P**, **Esc**, or mapped **Start** |
| Activate star power | **Enter** or mapped star power button when **READY** |
| Go back one menu | **Esc** or **red** |

If notes consistently feel early or late, run `fretline calibrate` and tap
along to the clicks using your usual audio output.

## Extra CLI tools

```sh
# Record a terminal replay (.cast, playable with asciinema play)
fretline play "/path/to/song" --theme synthwave --record run.cast

# Export a chart to readable ASCII guitar tablature
fretline tab "/path/to/song" lead expert

# Machine-readable song inspection or play summary
fretline inspect --json "/path/to/song"
```

## Documentation

- [Player reference](docs/reference.md) — song formats, CLI flags, themes, scoring, controller profiles, and tuning
- [Raspberry Pi / ARM appliance guide](docs/pi-appliance.md) — auto-login kiosk setup, Bluetooth controllers, and 60 FPS tuning
- [Song server guide](server/README.md) — stream songs over HTTP from another machine
- [Release process](docs/releases.md) — automated multi-arch GitHub Releases
