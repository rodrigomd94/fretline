# Fretline

Play five-fret rhythm guitar in a Linux terminal. Point Fretline at your
unpacked Clone Hero or YARG songs and play with a keyboard or guitar controller.
Play solo, or bring a friend: you can take lead on Expert while they play bass
on Easy, as long as the song includes both tracks.

**Low on disk space?** [Run a separate song server](server/README.md) and
stream tracks over HTTP, or keep using a local song folder as before.

## Play your first song

You'll need a current stable [Rust toolchain](https://rustup.rs/) (1.89+), a C
linker, FFmpeg with `ffplay`, and `curl` (for remote song servers). On Debian
or Raspberry Pi OS, `build-essential`, `ffmpeg`, and `curl` provide those
tools.

From the repository folder, run:

```sh
cargo install --locked --path .
fretline browse "/path/to/your/songs"
```

Replace the path with the folder that holds your songs. Fretline remembers it:
next time, just run `fretline browse`. If the shell can't find `fretline` after
installation, add `$HOME/.cargo/bin` to your `PATH`. Run `fretline --help` for
all commands and environment variables.

1. Type part of an artist or song title to search. Use **↑/↓** (or **PgUp/PgDn**,
   **Home/End**) and **Enter** — or **strum** and the **green fret** — to select
   a song. The detail panel shows charted instruments, difficulties, and saved
   personal bests.
2. Choose **Solo**, then an instrument and difficulty. You'll only see parts
   that are charted; if there's only one instrument, Fretline skips that step.
3. Hold the matching frets and strum as the notes reach the **hit line**.
   On a keyboard, **A S D F G** are the frets, from green to orange, and
   **Space** strums. If your terminal doesn't report key releases, tap a fret
   to toggle it; **0** clears all frets.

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

**Have a second monitor?** Once you're in couch setup, run this in another
terminal on the same machine, as the same user:

```sh
fretline attach --player 2
```

Move that window to the second monitor, then **focus the original terminal** for
keyboard input. The second window only displays P2. Close it to bring both
highways back, or run the command again to reattach mid-song. No tmux required.

## Useful shortcuts

| To… | Use… |
| --- | --- |
| Show only playable songs | **F3** or **yellow** in the library |
| Open settings or test a controller | **F2** or **blue** in the library |
| Pause a song | **P**, **Esc**, or mapped **Start** |
| Retry a tricky passage | **Practice the last 10 seconds** in the solo pause menu |
| Activate star power | **Enter** or the mapped star power button when the meter reads **READY** |
| Go back one menu | **Esc** or **red** |

If the notes consistently feel early or late, run `fretline calibrate` and tap
along to the clicks using your usual audio output.

The [player reference](docs/reference.md) covers song formats, direct play and
practice commands, note symbols, scoring, controller profiles, and Raspberry Pi
performance checks.
