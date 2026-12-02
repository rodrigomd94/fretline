# fretline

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
(case-insensitive, any word order). `/` explicitly starts a search, useful for
queries beginning with `y` because Y normally toggles playable-only. While
searching, Backspace edits, Esc/red clears, and Enter/green selects. Search
also includes matches discovered while scanning.

The focused terminal keyboard and Santroller control the **same player**;
you can hold guitar frets and strum with Space, or build a chord using both.
In the library use ↑/↓, Enter, Esc (back), and Y (filter). In a song use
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
of all five frets, both strums, Start and whammy. Choose any row with Enter or
green to edit it; assigning a control used by another compatible fret/strum
swaps the two. Esc cancels capture without saving. Select **Test inputs** (or
press T) to try every control without navigating; Esc or ten seconds ends the
test. If navigation itself is misbound, use F2, keyboard arrows and Enter.
Start pauses/resumes. A mapped whammy axis shows its level and bends held
sustain tails visually; it does not change audio pitch or scoring.

The redraw target is independent of scroll speed: 60 frames per second by
default, adjustable with `FRETLINE_FPS=30` (15–120 allowed). Terminal cells
still move in whole-row steps; no display refresh rate is guaranteed.

The strip just below the target briefly marks successful lanes with `+` and
mistakes with `x`. Its label distinguishes misses, wrong frets, extra strums
and dropped holds. For a hit it shows ON TIME (within 25 ms), EARLY or LATE.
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

The live HUD shows points, current combo, best combo and multiplier. Each
hit earns 50 points per gem (an open note is one); a chord advances the combo
once. The 10th, 20th and 30th consecutive hits reach 2×, 3× and 4×. Each
completed sustain lane earns a flat 25 points. Misses and rejected strums
reset the combo, not the accumulated score. Practice passes score separately.

The highway is centered. At 76 columns or wider the score panel sits to its
left, with a meter for the next multiplier; narrower terminals use a compact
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
