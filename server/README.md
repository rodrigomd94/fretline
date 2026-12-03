# Host a Fretline song library

Keep your unpacked song library on one computer and play it from another.
The host doesn't need Fretline, a terminal session, or a sound device. The
client doesn't install the server and doesn't store a copy of the audio.

## Try it on one computer

1. In `server/`, with Go 1.22+ and FFmpeg (with `libopus`) installed:

   ```sh
   CGO_ENABLED=0 go build -ldflags="-s -w" -o fretline-server .
   ./fretline-server -songs "/path/to/one/song" -cache "$HOME/.cache/fretline-mixes"
   ```

   Start with **one song folder**. A whole library works too—the server
   prepares multi-stem mixes in parallel (tune concurrency with `-jobs N`,
   default `min(NumCPU, 4)`) before accepting connections, skips any broken
   multi-stem song with a warning, and reuses unchanged mixes on later starts.
   Single-file audio is served as-is.

2. In another terminal, with Fretline, `curl`, and `ffplay` installed:

   ```sh
   fretline browse http://127.0.0.1:8787
   ```

   Pick a song as usual. Opening the library fetches a JSON catalog. Selecting
   a song fetches its chart and reveals its authored instruments and levels.
   Audio streams directly from the server to `ffplay` with normal HTTP byte-range
   seeking; neither the server nor the network judges notes.

3. To make it your default, run `fretline server http://127.0.0.1:8787`, then
   `fretline browse`. Or use **F2 → Song server** in the library (which reloads
   immediately). Run `fretline server` to see the setting, or `fretline server off`
   to return to your saved local library. An explicit folder or URL overrides
   the source.

## LAN or VPS

The default listener is **loopback only**. For a trusted LAN, set
`-listen 192.168.1.20:8787` (replace the IP with the host's LAN address), and
use `http://192.168.1.20:8787` on the client. Do not use `127.0.0.1` on the Pi
unless the server or a tunnel is running on the Pi itself.

For a personal VPS, keep the loopback listener and use an SSH tunnel from the
client: `ssh -N -L 8787:127.0.0.1:8787 user@your-vps`. Leave it running and
connect Fretline to `http://127.0.0.1:8787`. A private VPN or HTTPS reverse
proxy with network access controls is another option. **The server has no
built-in authentication**: anyone who can reach it can download the songs.
Don't publish music you don't have permission to distribute.

## Storage and updates

- Server: restart to rescan (supports graceful `SIGINT`/`SIGTERM` shutdown).
  Mixes are cached outside the source songs keyed by relative path, size, and
  modification time; stale mixes are not pruned automatically. Stop the server
  before clearing its cache.
- Client: the catalog stays in memory; only the currently selected chart uses
  private temporary storage. Audio uses `ffplay`'s bounded input buffering.
  There's no offline audio cache or automatic resume after a lost connection.
- HTTP contract: `GET`/`HEAD /v1/catalog.json` lists `id`, `title`, `chart` and
  `audio`. For each ID, `GET`/`HEAD /v1/songs/{id}/notes.{chart}` and
  `GET`/`HEAD /v1/songs/{id}/audio.{audio}` serve the indexed files. No directory
  listing, uploads, or custom streaming protocol.
