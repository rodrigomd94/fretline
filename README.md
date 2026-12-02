# fretline

## Install on Linux

Install a current stable Rust toolchain (including Cargo and a C linker) and
FFmpeg **with `ffplay`**; on Debian/Raspberry Pi OS the OS packages are
`build-essential` and `ffmpeg`. Check `ffplay -version` and `ffplay -devices`
(`lavfi` is required for stem mixing and calibration). From a checkout of
this version:

```sh
cargo install --locked --path .
export PATH="$HOME/.cargo/bin:$PATH"  # only needed if Rust isn't already on PATH
command -v fretline
fretline --version
fretline browse
```

Use `fretline browse "/path/to/songs"` the first time on a new machine.
Repeat the install command after updating the source. No root privileges
are needed to install the game in the default Cargo bin directory.

Browse an unpacked song library with the guitar:

```sh
fretline browse "/path/to/songs"
```

Next time, `fretline browse` reopens that folder. The list fills while scanning.
Strum up/down to move, press green to select a song and then a difficulty, and
press red to go back (or exit from the library). The list returns when the song
finishes. Yellow toggles between all songs and playable only. Charts without
five-fret lead guitar and folders without a supported `song.*` audio file
or instrument stems are marked rather than offered for playback.

In the library, type artist or title words to filter the list immediately
(case-insensitive, any word order). `/` or the orange fret explicitly focuses
the search box. All letters, including Y, are search text. While
searching, Backspace edits, Esc/red clears, and Enter/green selects. Search
also includes matches discovered while scanning.

The focused terminal keyboard and Santroller control the **same player**;
you can hold guitar frets and strum with Space, or build a chord using both.
In the library use ↑/↓, Enter, Esc (back), and F3 (playable-only filter). In a song use
**A S D F G** for green through orange, and **Space** or ↑/↓ to strum.
Terminals that report key releases support normal held chords and sustains.
Otherwise tap a fret to toggle it, tap it again to release, or press **0**
to release all keyboard frets. In toggle mode tap rather than holding keys
to avoid terminal auto-repeat. The highway shows which mode is active.
No keyboard device permissions are required. To skip guitar discovery and
mapping entirely, prefix a command with `FRETLINE_KEYBOARD_ONLY=1`.

Inspect one unpacked Clone Hero/YARG song folder without copying or changing it:

```sh
cargo run --offline -- inspect "/path/to/song folder"
```

The inspector reads UTF-8 `notes.chart` or, if absent, `notes.mid`. It reads `song.ini` if present (which takes
precedence for title and artist). It reports five-fret lead guitar difficulties
with playable notes, counting a chord as one note, and lists audio filenames.
Standard tick-based MIDI charts support `PART GUITAR` and legacy `T1 GEMS`,
tempo changes, chords and per-lane sustains. Authored force-HOPO/force-strum
phrases override natural HOPOs. CH tap phrases (104), `[ENHANCED_OPENS]` and
Phase Shift SysEx open/tap phrases are supported. On a new machine, run
`cargo fetch --locked` once before offline builds.
To hear the song and watch the hardest available guitar track scroll in the
terminal, install FFmpeg with `ffplay` on PATH, then run:

```sh
cargo run --offline -- preview "/path/to/song folder"
```

On Linux with a Santroller guitar, replace `preview` with `play`. Follow the
seven prompts the first time: press and release green through orange,
then strum up and down. Bindings are saved per controller in
`$XDG_CONFIG_HOME/fretline/controllers` (usually `~/.config/fretline/controllers`).
Prefix a play command with `FRETLINE_REMAP=1` to replace its mapping.
Button and hat-axis strums are supported. If autodetection fails, set `FRETLINE_JOYSTICK` to the
guitar's `/dev/input/jsN` device.

In a terminal, `play` asks you to choose an authored difficulty by keyboard
before mapping the guitar. If the song has only one track, it tells you and
continues. To skip the prompt, append `easy`, `medium`, `hard` or `expert`
after the song folder. `preview` and noninteractive play default to the hardest
available track. `inspect` lists the tracks; absent difficulties are not generated.

Play each head at the fixed `HIT LINE` (±100 ms):

| Mark | Action |
| --- | --- |
| `▄▄▄` | Hold the fret in this lane and strum. |
| `━━━━━━━━━━━━` | A single unlettered magenta bar across all lanes: strum **with no frets held**. |
| `◀◆▶` | Hammer on or pull off to this lane after hitting the previous note, or strum to restart the chain. |
| `✦✦✦` | Tap this fret without needing a streak. Strumming also works. |
| `┃` | Sustain tail: keep that fret held until the tail passes the line; no extra strum. |
| `┆` | A grey broken tail: this lane's sustain was missed or released early. |

The highway scrolls at 20 terminal rows per second. To spread a dense riff
out more, prefix your play or preview command with `FRETLINE_SCROLL=25`; try
`FRETLINE_SCROLL=14` for more look-ahead. The range is 8–30. This is visual
spacing only: the audio speed, chart timestamps and scoring window don't change.

In the library press **F2** or the **blue fret** for Settings. Select Refresh
rate to cycle and save a preset, or Calibrate audio timing to start the click
test. **Controller mappings** lists the physical assignments and live states
of all five frets, both strums, Start, whammy and Star power. Choose any row with Enter or
green to edit it; assigning a control used by another compatible fret/strum
swaps the two. Esc cancels capture without saving. Select **Test inputs** (or
press T) to try every control without navigating; Esc or ten seconds ends the
test. If navigation itself is misbound, use F2, keyboard arrows and Enter.
Start pauses/resumes. A mapped whammy axis has a live meter, including at
rest. Press it during a held sustain to animate its tail; pressing farther
makes the wave wider. It does not change audio pitch or scoring.

The redraw target is independent of scroll speed: 60 frames per second by
default, adjustable with `FRETLINE_FPS=30` (15–120 allowed). Terminal cells
still move in whole-row steps; no display refresh rate is guaranteed.

The strip just below the target briefly marks successful lanes with `+` and
mistakes with `x`. Its label distinguishes misses, wrong frets, extra strums
and dropped holds. For a hit it shows ON TIME (within 25 ms), EARLY or LATE.
On a hit, the fret bracket briefly widens from `[_]` to `[__]` in its own
lane color. A mistake still flashes a cross.
Incoming note heads and sustain tails take precedence over these effects.
These are visual cues only; the scoring window and audio are unchanged.

`Misses` counts chart heads that expired. The separate `Strums` row counts
rejected strums, not additional missed notes. An out-of-window strum within
200 ms of the next head or most recently expired head gets an early/late label;
this is proximity feedback, not a measurement of controller or audio latency.

Lower frets can stay held under a higher single note; chords require an exact
match. The HUD counts sustain lanes completed and dropped separately from heads.
The default HOPO rule uses a change to a single note within one third of a beat;
chart forced and tap markers override it. Custom song.ini HOPO settings are not
implemented. Set `NO_COLOR=1` to disable lane colors. Press Ctrl+C to quit.

Timing follows ffplay's reported audio clock and the chart's BPM changes and
Offset. Single-file songs play directly. When separate stems are present,
ffplay's `lavfi` input mixes backing (`song`), guitar, rhythm, bass, keys,
drums (including `drums_1` through `_4`), vocals (including `_1` and `_2`)
and crowd in one player. A backing file isn't required. Preview clips and
album art are ignored; only one encoding per stem is used. Multitrack loops
trim the mixed stream and may take longer to start far into a song.

Run `fretline calibrate` and tap Space or strum with the audible clicks for
12 seconds. Use your normal audio output. At least eight consistent taps
are needed; a successful run saves the median offset to the Fretline config
directory (`offset_ms`). Esc cancels without saving. Recalibrate when you
switch output devices. To override the saved result for a run, prefix
your command with `FRETLINE_OFFSET_MS=40` to move both the visible notes and
their scoring windows 40 ms later (use `-40` to move them earlier). This
does not stretch audio or fix drift. If sync worsens over a song, compare
the same passage on wired audio and report the song, time and direction.
The highway uses the terminal's available height, keeping the scroll speed
fixed: a taller window shows more upcoming notes, not faster ones.

## Practice and measurement

Choose **Settings → Game mode** (Enter/green toggles, saved between runs).
Standard uses the combo rules below. Accuracy gives each note head up to
1,000 points, decreasing linearly to zero at ±100 ms. A chord counts once;
misses earn zero, with no multiplier or hold bonus. Timing accuracy is earned
points divided by the maximum for all judged heads, not just the ones hit.

Completing a full song shows the score, note hit percentage, timing accuracy,
best combo and previous personal best. Green/Enter retries the same chart
and difficulty; red/Esc returns to the library (or finishes direct `play`).
Records live in `$XDG_DATA_HOME/fretline/records` (default
`~/.local/share/fretline/records`), keyed by chart content, difficulty, mode
and scoring version. Quitting early, previewing, CLI loops and full-song runs
that entered practice do **not** update records.

**Engine comparison:** Strums may be prefretted, but still need an in-window
strum. For an unstrummed HOPO or tap, Fretline requires a matching fret change
inside the window; simply holding the fret early never auto-hits the note.
This is finite front-end behavior, not a clone of YARG's full engine.
[YARG's default guitar preset disables infinite front end](https://github.com/YARC-Official/YARG.Core/blob/1541466f90514492fbb423904298b8072c8556b5/YARG.Core/Game/Presets/EnginePreset.Instruments.cs#L86-L100);
[Casual enables it](https://github.com/YARC-Official/YARG.Core/blob/1541466f90514492fbb423904298b8072c8556b5/YARG.Core/Game/Presets/EnginePreset.Defaults.cs#L7-L20).
**Star power (Standard only):** A phrase strum is a solid blue tile (`▄★▄`).
A phrase hammer-on or pull-off (`⋆◇⋆`) is a bright blue hollow diamond with no
background fill; a phrase tap is `✦★✦`. The lane still identifies the fret. Phrases
come from `.chart` `S 2` events or lead MIDI note 116. Hit every head in a phrase to earn 25%
energy (cap 100%). A missed head turns the remaining notes in that phrase back
to ordinary notes; previously earned energy and later phrases are unaffected.
Completing the phrase sends a short `✦` sweep across the meter. The **STAR POWER** meter sits directly below the hit line:
each section is 25%, and the double divider marks the 50% activation threshold.
It reads **READY** when you can activate and **ACTIVE** as it drains. Moving a mapped whammy bar during a held phrase sustain
can earn extra energy, not direct points. At 50% or above, press **Enter** or
an unused button assigned under **Controller mappings → Star power**. Active
power doubles both head and sustain scoring (up to 8×) and drains a full tank
in 16 seconds of song time. While active, the highway turns dark blue, the
frets retain their own colors, and `ACTIVE ×N` shows your total multiplier.
`NO_COLOR` keeps the text cue without the tint. The rock meter is independent. These are Fretline
rules, not a claim of YARG leaderboard parity. Standard PBs use scoring v3;
older records are kept and Accuracy records are unchanged.

The **ROCK** meter shows current performance in both modes, not cumulative
accuracy or star power. It starts at 50%, gains 2 points per hit chord or
single note, and loses 5 per missed head. Rests, dropped tails and rejected
strums don't drain it again. At 25% or below it reads **DANGER**. Full songs
normally continue at zero; **Settings → Fail on empty rock meter** enables
song failure and remembers the choice. On failure use green/Enter to retry or
red/Esc to leave; no record is written. Loops and practice never fail.

The live HUD shows points, current combo, best combo and multiplier. Each
hit earns 50 points per gem (an open note is one); a chord advances the combo
once. The 10th, 20th and 30th consecutive hits reach 2×, 3× and 4×. Standard
adds 25 base points per quarter-note beat **per held lane**, multiplied by the
current combo tier. Points accrue during the sustain, follow chart tempo changes,
and stop at release; there is no completion bonus. Whammy alone adds no points.
Standard personal bests use a new scoring version; old records aren't overwritten.
Accuracy records and scoring are unchanged. Misses and rejected strums
reset the combo, not the accumulated score. Practice passes score separately.

The highway is centered. At 82 columns by 21 rows or larger, the score panel
sits to its left with a vertical rock gauge beside it; the multiplier changes
from white to cyan, yellow and magenta by tier. Smaller terminals use a compact
HUD below the target. Hold the strum bar up/down to scroll in menus, including
the pause menu. In a song only a fresh strum counts.

During gameplay press **P** or **Esc** to pause. Use the arrow keys or strum
bar to move, Enter or green to choose, and Esc or red to resume. **Practice
the last 10 seconds** replays the passage three times, then resumes at the
original position with the original song score. Pause during practice to
retry the current pass or return early. Practice feedback compares the
expected frets to the ones held at strum time. **Back to library** restores
the current song selection and search; direct `play` instead offers **End
session**. Ctrl+C still exits the program.

Append `--loop START END [PASSES]` to `play` or `preview` (seconds of song
audio). `--loop 20 30` plays that ten-second excerpt three times at normal
speed. Each pass restarts the audio player (a short gap), resets the score,
and judges only heads inside the excerpt. Guitar bindings last across passes.

For a repeatable Linux baseline, from the project directory:

```sh
cargo build --release --offline
python3 profile_riff.py "/path/to/song folder" 20 30
```

This samples the game and decoder every 25 ms for **one preview pass**. CPU is
averaged over wall time including startup (100% = one logical core); RSS is a
sampled high-water mark per process and can count shared pages twice. Frame
count measures output, not display refresh. The harness uses dummy audio and a
temporary output file: terminal painting, controller input, speaker latency and
audio underruns aren't tested. Repeat on the target Pi and also play the excerpt
in a real terminal before judging playability.

**Pi 4B acceptance check (not yet hardware-tested):** On 64-bit Raspberry Pi
OS, install as above and use the same charts as on desktop. Set `song` to the
Run to the Hills folder (single Opus file), then to Trogdor (Co-op) (MIDI
and multiple Ogg stems). For each chart run:

```sh
FRETLINE_FPS=30 fretline play "$song" expert --loop 20 30 3
FRETLINE_FPS=60 fretline play "$song" expert --loop 20 30 3
fretline play "$song" expert
```

Use the same wired audio and guitar throughout. Check for dropouts, late input
and timing drift from the opening riff to the end; record the OS, FPS and
audio device. A headless desktop benchmark cannot establish Pi playability.
