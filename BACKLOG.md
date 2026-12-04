# Backlog

All previously tracked backlog items (slow-down practice with synced audio/highway and opt-in interactive P2 over `fretline attach --play`) have been implemented!

## Future ideas (unscheduled)
- **Drums & MIDI e-drums:** Parse `[ExpertDrums]` / `PART DRUMS` (4-lane + kick bar, optional Pro Drums cymbal markers), support USB MIDI e-drum kits (`ALSA rawmidi`/`seq`) alongside keyboard/gamepad input, and wire independent drum stem muting. *(Deferred until physical MIDI drums are on hand for testing.)*
- Hardware verification of Raspberry Pi 4B playability at 30/60 FPS with USB/Bluetooth guitars.
- Optional custom `song.ini` HOPO threshold overrides (`hopo_frequency` / `eighthnote_hopo`).
