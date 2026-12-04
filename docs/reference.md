# Fretline player reference

New here? [Install Fretline and play your first song](../README.md#play-your-first-song).

## Commands and practice

| Command | What it does |
| --- | --- |
| `fretline browse [folder\|url]` | Scan a local library (and remember its location) or browse a [song server](../server/README.md). Omit the argument on later runs. |
| `fretline server [url\|off]` | Show, set, or disable the default song server URL. |
| `fretline inspect [--json] "/path/to/song"` | List charted parts, difficulties, note counts, and audio files without changing the song (`--json` outputs structured JSON). |
| `fretline tab "/path/to/song" [part] [diff] [START END]` | Export a chart (or time range in seconds) as horizontal ASCII five-fret tablature. |
| `fretline preview "/path/to/song"` | Play the audio and watch the highway without scoring. Accepts `--loop`, `--speed 50..100`, `--theme`, and `--record FILE.cast`. |
| `fretline play "/path/to/song" bass medium` | Play a specific track. Accepts `--loop`, `--speed 50..100`, `--theme`, `--record FILE.cast`, and `--json`. |
| `fretline calibrate` | Measure and save your timing offset. |
| `fretline attach --player 2 [--play] [--addr HOST:PORT]` | Display P2 from a running couch session locally or over SSH/LAN TCP. Display-only by default; pass `--play` to send keyboard/guitar input back to the host. |
| `fretline --help` / `--version` | Show CLI usage and environment variables, or print the installed version (`-h`, `-V`). |

Direct `play` and `preview` accept `lead`, `bass`, `rhythm`, or `coop`.
Preview defaults to lead if available, otherwise the first available part in
that order, at its hardest difficulty. A part changes the notes, not the mix.

To practice seconds 20–30 on Hard three times at 75% speed:

```sh
fretline play "/path/to/song" lead hard --loop 20 30 3 --speed 75
```

Loops support pitch-preserving slow-down (`50%`–`100%`) while keeping the audio
and note highway locked in sync. Each pass restarts the audio and scores the
excerpt separately. You can also pause a solo song to cycle **Practice speed**
(`100% / 85% / 75% / 50%`), select **Practice the last 10 seconds**, or open
**Practice a section…** (populated from `.chart` `[Events]` or MIDI section
markers). After three passes (or when resuming from pause), a brief 3-2-1
countdown plays before the song resumes at the original position with its
original score. Using practice or slow-down makes that run ineligible for a
personal best.

### Library shortcuts, audio previews & setlists

In `fretline browse`, pausing on a playable song softly plays a faded audio
preview (`preview.*` if present, otherwise an excerpt from `preview_start_time`
in `song.ini`; toggleable in **Settings → Library audio preview**).

- `/` — search artist or title
- `F2` — Settings (themes, refresh rate, calibration, controller mappings,
  library audio preview, highway audio visualizer, **Player profiles**, and
  multi-folder local libraries + remote song server)
- `F3` — cycle filters (`All` / `Playable` / `Favorites`)
- `F4` — Couch co-op / **Battle (1v1 Score Tug-of-War)** (press `B` in setup to
  toggle between Co-op Band and 1v1 Battle)
- `F5` — jump to a random playable song
- `F6` — toggle favorite (`★`, per active player profile)
- `F7` — cycle sort order (`Artist` / `Title` / `Favorites` / `Best Score`)
- `F8` / `Tab` — add/remove highlighted song in the **Setlist queue** (`[#1]`…)
- `F9` — play the queued **Setlist** (or auto-generate a **Random 5-Song Setlist**
  when the queue is empty) with a cumulative **Setlist Complete** card at the end
- `F10` — clear the setlist queue

## Controllers

**Wired Santroller:** plug it in before starting Fretline. On first use, press
and release the five frets, then strum up and down when prompted.

**Bluetooth guitar:** pair it in Linux first. To find its joystick number:

```sh
grep -H . /sys/class/input/js*/device/name
```

If the guitar is `js1`, run `FRETLINE_JOYSTICK=/dev/input/js1 fretline browse`
and map it once. When Linux exposes the paired device address, the mapping
survives joystick renumbering. USB and Bluetooth use separate profiles because
the same guitar can report different buttons over each connection.

On later launches, Fretline prefers a wired Santroller, otherwise the only
connected Bluetooth guitar with a saved profile. Use `FRETLINE_JOYSTICK` to
override that choice or `FRETLINE_KEYBOARD_ONLY=1` to skip guitar discovery.
In solo play, the keyboard and selected guitar control the same player.

**To change a binding:** open **Settings → Controller mappings**. Select a
control with Enter or green; Esc cancels. This is also where you bind optional
Start, whammy, and star power controls. **Test inputs** shows what the controller
is sending (including frets, strums, Start, whammy, and star power) without
moving through menus. To redo the initial mapping, launch with
`FRETLINE_REMAP=1`. Profiles live under `$XDG_CONFIG_HOME/fretline/controllers`
(usually `~/.config/fretline/controllers`).

## Reading the highway

| Mark | How to play it |
| --- | --- |
| `▄▄▄` / `▀▀▀` | Hold the indicated fret and strum. For a chord, hold all indicated frets together. |
| `▄▄▄▄▄▄▄▄▄▄▄▄` | Open note: release all frets and strum. |
| `⢠⣤⡄` / `⠘⠛⠃` | Hammer-on or pull-off (white core): after hitting the previous note, change to this fret in time. Strumming also works. |
| `⣀✦⣀` / `⠉✦⠉` | Tap this fret in time; no streak needed. You can also strum it. |
| `┃` | Sustain: keep the fret held to earn points along the tail. A broken `┆` means the hold was missed or released. |

Lower frets can stay held under a higher single note; chords must match
exactly. You can fret before a strum. For an unstrummed hammer-on, pull-off,
or tap, you must **change** frets within the hit window (±100 ms); holding
the fret early won't trigger the note. The feedback strip labels hits within
25 ms as **ON TIME**, and other hits as **EARLY** or **LATE**. Missed notes
and rejected strums are counted separately.

## Scoring and records

- **Standard:** each gem earns 50 base points. A chord advances the combo once.
  The 10th, 20th, and 30th consecutive hits reach 2×, 3×, and 4×. Sustains earn
  25 base points per quarter-note beat per held lane at the current multiplier.
  Misses and rejected strums reset your combo, not your score.
- **Star power (Standard only):** hit every head in a blue star phrase to fill
  25% of the meter. Moving a mapped whammy bar during a held sustain applies a
  live pitch-wobble DSP bend to your instrument stem in the native mixer, and
  charges extra star power energy on held star sustains. Activate at 50% or above
  to double the multiplier (up to 8×). A full meter lasts 16 seconds of song time.
- **Accuracy:** earn up to 1,000 points per note head based on timing. A chord
  counts once; there are no multipliers or sustain bonuses. Select the mode in
  **Settings → Game mode**.
- **Rock meter:** starts at 50%, gains 2 points per hit, and loses 5 per missed
  head. Solo songs normally continue at zero. Turn on **Fail on empty rock
  meter** in Settings if you want failure enabled. Practice and co-op never fail.

Complete a solo song without practicing to compare it with your previous best.
Records (plus 20-point **PB pace ghost** checkpoints used to show live
`PB +1,450` / `-320` deltas during replay) are separate by player profile,
chart content, instrument, difficulty, mode, and scoring version. Default
profile records live in `$XDG_DATA_HOME/fretline/records` (custom profiles under
`$XDG_DATA_HOME/fretline/profiles/<profile>/records`). The Results card also
displays an early/late **Timing Distribution** sparkline with mean offset and
standard deviation, plus your **Weakest Section** with a one-key **`P` (Practice
at 75%)** jump when chart sections are available. Failed or interrupted runs
don't save a record.

## Song compatibility

Each song needs a UTF-8 `notes.chart` or a tick-based `notes.mid` (matched
case-insensitively), plus supported audio such as `song.ogg` or separate
instrument tracks. Fretline prefers `notes.chart` when both charts exist.
`song.ini` can supply title and artist. `inspect` counts a chord as one note
and is a useful first check if a song appears unavailable.

Supported five-fret MIDI parts are `PART GUITAR` (also legacy `T1 GEMS`),
`PART BASS`, `PART RHYTHM`, and `PART GUITAR COOP`. Fretline reads tempo
changes, per-lane sustains, authored force-HOPO/strum markers, taps, and open
notes. It also reads star phrases (`S 2` in `.chart`, note 116 in MIDI).
Custom `song.ini` HOPO settings aren't implemented.

One `ffplay` process plays either the song file or the mixed stems: backing,
guitar, rhythm, bass, keys, drums, vocals, and crowd. A backing file isn't
required. Album art and preview clips are ignored. A bass audio file alone
doesn't make bass playable: the chart needs bass notes too. Multi-stem resumes
and loops seek each demuxer close to the target timestamp before trimming so
starting late in a song stays fast on low-power CPUs.

## Timing and display

Playback follows the audio clock. If the offset feels consistent but wrong,
run calibration (`fretline calibrate` or **Settings → Calibrate audio timing**,
which also displays your current offset) on your usual output and tap Space or
strum along for 12 seconds. At least eight consistent taps are needed; Esc
cancels without saving. Recalibrate after switching audio devices.

| Setting | Effect |
| --- | --- |
| `FRETLINE_OFFSET_MS=40` | Move notes and their scoring windows 40 ms later; a negative value moves them earlier. This won't fix timing drift. |
| `FRETLINE_SCROLL=25` | Spread the notes apart visually. Range: 8–30 rows/sec; default: 20. Audio speed doesn't change. |
| `FRETLINE_FPS=30` | Set the redraw target. Range: 15–120; default: 60. You can also save a refresh rate in Settings. |
| `FRETLINE_THEME=synthwave` | Select a color theme (`default`, `crt`, `amber`, `synthwave`, or `stealth`). Also selectable in **Settings → Theme** or via `--theme`. |
| `FRETLINE_ATTACH_ADDR=127.0.0.1:9876` | Also accept TCP P2 display connections on the couch host (for SSH port forwarding or trusted LAN). |
| `FRETLINE_VISUALIZER=0` | Override the saved right-side highway audio EQ visualizer (`0`/`1`; also toggleable in **Settings** or with **`E`** in the pause menu). |
| `FRETLINE_NO_STEM_MUTE=1` | Keep your instrument stem audible on misses instead of muting it during local multi-stem playback. |
| `FRETLINE_AUDIO=ffplay` | Force the legacy single-process `ffplay` backend instead of the native low-latency stem mixer. |
| `NO_COLOR=1` | Turn off lane colors and album art while keeping note symbols and text cues (empty `NO_COLOR=""` keeps colors enabled). |

### Terminal-native extras

- **Smooth half-block scrolling & combo sparks:** Notes step in half-cell
  increments (`▀▀▀`/`▄▄▄`) for 2× vertical resolution, and 4×/8× or Star Power
  hits emit subtle Braille sparks beside the highway rails.
- **Themes & Stealth mode:** Switch between `Default`, `CRT Green`,
  `Amber Monochrome`, `Synthwave`, and `Stealth (htop)` in **Settings → Theme**
  or via `--theme`.
- **Live 8-band Audio EQ visualizer:** When using the native stem mixer on 80+
  column terminals, a vertically centered 8-band Goertzel spectrum meter pulses
  in real time on the right side of the highway (toggleable in **Settings →
  Highway audio visualizer**, mid-song via **`E`** in the pause menu, or via
  `FRETLINE_VISUALIZER=0/1`; automatically hidden in Stealth theme).
- **Asciinema `.cast` replays:** Pass `--record run.cast` to `play` or `preview`
  to record an asciinema v2 replay you can play back with `asciinema play run.cast`.
- **Half-block album art:** If a local song folder contains `album.png`,
  `album.jpg`, or `album.webp` and `ffmpeg` is installed, the library detail
  panel renders a crisp truecolor thumbnail lazily in the background.
- **SSH / LAN P2 display & interactive co-op:** Launch the couch host with
  `FRETLINE_ATTACH_ADDR=127.0.0.1:9876 fretline browse`, forward port `9876`
  over SSH (`ssh -L 9876:127.0.0.1:9876 host`), and connect from another
  machine or phone (Termux) with `fretline attach --player 2 --addr 127.0.0.1:9876`
  (display-only) or add `--play` to send P2's keyboard or guitar input back to
  the host. If an interactive P2 disconnects mid-song, Fretline releases any held
  frets and hands P2 back to the host cleanly without resetting scores.
- **JSON & ASCII tab export:** Pipe `fretline inspect --json` or
  `fretline play --json` into `jq`, or print any riff with `fretline tab`.
- **Dynamic window title:** Updates the terminal tab/window title via OSC 0
  with live song, multiplier, and combo (and restores it on exit).
- **Dedicated Pi console:** See the [Raspberry Pi appliance guide](pi-appliance.md)
  to boot a Pi directly into Fretline on `tty1` with no desktop environment.

## Installation and Raspberry Pi checks

- If audio or calibration won't start, check `ffplay -version` and `ffplay
  -devices`. The FFmpeg build needs `lavfi` for stem mixing and calibration.
- For remote song servers, `curl` must be on `PATH`. Changing **Settings →
  Song server** in the library reloads the source immediately.
- For offline builds, run `cargo fetch --locked` once with internet access,
  then `cargo install --locked --offline --path .` from the checkout. Repeat
  the install command after updating the source, not before every game.
- **Pi 4B playability hasn't been hardware-tested.** Try one single-file song
  and one multitrack song at 30 and 60 FPS. Play through the last chorus and
  listen for dropouts or timing drift, using the same guitar and audio output.

For a repeatable benchmark on Linux, run these from the project folder:

```sh
cargo build --release --locked --offline
python3 profile_riff.py "/path/to/song" 20 30
```

The [profiling script](../profile_riff.py) samples CPU and peak resident
memory during one preview pass. It uses dummy audio and writes frames to a
file, so it doesn't measure terminal painting, controller latency, or audible
dropouts. A real playthrough is still the important check.
