//! Zero-dependency native Linux stem mixer (PulseAudio/PipeWire + ALSA via `dlopen`)
//! backed by synchronized `ffmpeg` PCM pipes for instant per-instrument stem muting.
use std::{
    ffi::{CStr, c_char, c_int, c_long, c_uint, c_ulong, c_void},
    io::{self, Read},
    process::{Child, ChildStdout, Stdio},
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::Instant,
};

use crate::{
    audio::{SongAudio, StemPlan},
    playback::{AudioClock, ClockAnchor},
};

const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: usize = 2;
/// 10 ms mixing quantum (480 stereo frames = 960 i16 samples = 1920 bytes).
const CHUNK_FRAMES: usize = 480;
const CHUNK_SAMPLES: usize = CHUNK_FRAMES * CHANNELS;
/// 15 ms linear fade step (720 frames) for click-free mute/unmute transitions.
const RAMP_STEP: f32 = 1.0 / 720.0;
const MAX_PLAYERS: usize = 2;

/// Lock-free handle used by the gameplay loop to mute/unmute player stems and trigger miss SFX.
#[derive(Clone)]
pub struct MixerControl {
    shared: Arc<MixerShared>,
}

struct MixerShared {
    muted: [AtomicBool; MAX_PLAYERS],
    clunk_seq: AtomicU64,
    has_stem: [bool; MAX_PLAYERS],
    stem_mute_enabled: bool,
}

impl MixerControl {
    pub fn noop() -> Self {
        Self {
            shared: Arc::new(MixerShared {
                muted: [const { AtomicBool::new(false) }; MAX_PLAYERS],
                clunk_seq: AtomicU64::new(0),
                has_stem: [false; MAX_PLAYERS],
                stem_mute_enabled: false,
            }),
        }
    }

    fn new(has_stem: [bool; MAX_PLAYERS], stem_mute_enabled: bool) -> Self {
        Self {
            shared: Arc::new(MixerShared {
                muted: [const { AtomicBool::new(false) }; MAX_PLAYERS],
                clunk_seq: AtomicU64::new(0),
                has_stem,
                stem_mute_enabled,
            }),
        }
    }

    #[inline]
    pub fn set_muted(&self, player: usize, muted: bool) {
        if let Some(slot) = self.shared.muted.get(player) {
            slot.store(muted && self.shared.stem_mute_enabled, Ordering::Relaxed);
        }
    }

    #[inline]
    pub fn trigger_clunk(&self) {
        self.shared.clunk_seq.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn has_isolated_stem(&self, player: usize) -> bool {
        self.shared.stem_mute_enabled && self.shared.has_stem.get(player).copied().unwrap_or(false)
    }
}

/// Subtle ~55 ms damped muted-string guitar thud synthesized in Rust (zero external SFX files).
#[derive(Default)]
struct ClunkSynth {
    pos: usize,
    active: bool,
    rng: u32,
}

impl ClunkSynth {
    const LEN_FRAMES: usize = 2640; // 55 ms at 48 kHz

    fn trigger(&mut self) {
        self.pos = 0;
        self.active = true;
        if self.rng == 0 {
            self.rng = 0x5EED_C0DE;
        }
    }

    #[inline]
    fn next_sample(&mut self) -> f32 {
        if !self.active {
            return 0.0;
        }
        let i = self.pos;
        if i >= Self::LEN_FRAMES {
            self.active = false;
            return 0.0;
        }
        self.pos += 1;
        let t = i as f32 / SAMPLE_RATE as f32;
        // Fast percussive attack + warm damped decay
        let env = (-t * 68.0).exp() * (1.0 - (-t * 900.0).exp());
        let tone = (t * 2.0 * std::f32::consts::PI * 112.0).sin() * 0.65
            + (t * 2.0 * std::f32::consts::PI * 176.0).sin() * 0.35;
        // Brief pick/string scratch transient in first 12 ms
        self.rng = self.rng.wrapping_mul(1664525).wrapping_add(1013904223);
        let noise = ((self.rng >> 16) as f32 / 32768.0 - 1.0) * (-t * 240.0).exp() * 0.35;
        (tone + noise) * env * 4600.0
    }
}

/// Mix backing PCM + gain-ramped controllable stems + optional miss clunk into `out`.
fn mix_chunk(
    backing: &[i16],
    stems: &[(&[i16], f32)],
    gains: &mut [f32],
    clunk: &mut ClunkSynth,
    out: &mut [i16],
) {
    let frames = out.len() / CHANNELS;
    for f in 0..frames {
        for (gain, (_, target)) in gains.iter_mut().zip(stems.iter()) {
            if *gain < *target {
                *gain = (*gain + RAMP_STEP).min(*target);
            } else if *gain > *target {
                *gain = (*gain - RAMP_STEP).max(*target);
            }
        }
        let sfx = clunk.next_sample();
        let base = f * CHANNELS;
        for ch in 0..CHANNELS {
            let idx = base + ch;
            let mut sum = f32::from(backing[idx]) + sfx;
            for ((pcm, _), &gain) in stems.iter().zip(gains.iter()) {
                sum += f32::from(pcm[idx]) * gain;
            }
            out[idx] = sum.clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
        }
    }
}

// ---------------------------------------------------------------------------
// Dynamic Linux audio sinks (PulseAudio/PipeWire first, ALSA fallback)
// ---------------------------------------------------------------------------

#[link(name = "dl")]
unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
}

const RTLD_NOW: c_int = 2;
const RTLD_LOCAL: c_int = 0;

unsafe fn load_sym<T>(handle: *mut c_void, name: &CStr) -> Option<T> {
    let ptr = unsafe { dlsym(handle, name.as_ptr()) };
    if ptr.is_null() {
        None
    } else {
        Some(unsafe { std::mem::transmute_copy(&ptr) })
    }
}

#[repr(C)]
struct PaSampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}

#[repr(C)]
struct PaBufferAttr {
    maxlength: u32,
    tlength: u32,
    prebuf: u32,
    minreq: u32,
    fragsize: u32,
}

const PA_SAMPLE_S16LE: c_int = 3;
const PA_STREAM_PLAYBACK: c_int = 1;

type PaSimpleNewFn = unsafe extern "C" fn(
    server: *const c_char,
    name: *const c_char,
    dir: c_int,
    dev: *const c_char,
    stream_name: *const c_char,
    ss: *const PaSampleSpec,
    map: *const c_void,
    attr: *const PaBufferAttr,
    error: *mut c_int,
) -> *mut c_void;
type PaSimpleWriteFn = unsafe extern "C" fn(*mut c_void, *const c_void, usize, *mut c_int) -> c_int;
type PaSimpleLatencyFn = unsafe extern "C" fn(*mut c_void, *mut c_int) -> u64;
type PaSimpleDrainFn = unsafe extern "C" fn(*mut c_void, *mut c_int) -> c_int;
type PaSimpleFreeFn = unsafe extern "C" fn(*mut c_void);

struct PulseSink {
    lib: *mut c_void,
    handle: *mut c_void,
    write_fn: PaSimpleWriteFn,
    latency_fn: PaSimpleLatencyFn,
    drain_fn: PaSimpleDrainFn,
    free_fn: PaSimpleFreeFn,
}

// SAFETY: `PulseSink` is created on the thread or moved exclusively to the dedicated mixer thread.
unsafe impl Send for PulseSink {}

impl PulseSink {
    fn open() -> Option<Self> {
        let lib = unsafe { dlopen(c"libpulse-simple.so.0".as_ptr(), RTLD_NOW | RTLD_LOCAL) };
        if lib.is_null() {
            return None;
        }
        let result = (|| unsafe {
            let new_fn: PaSimpleNewFn = load_sym(lib, c"pa_simple_new")?;
            let write_fn: PaSimpleWriteFn = load_sym(lib, c"pa_simple_write")?;
            let latency_fn: PaSimpleLatencyFn = load_sym(lib, c"pa_simple_get_latency")?;
            let drain_fn: PaSimpleDrainFn = load_sym(lib, c"pa_simple_drain")?;
            let free_fn: PaSimpleFreeFn = load_sym(lib, c"pa_simple_free")?;
            let spec = PaSampleSpec {
                format: PA_SAMPLE_S16LE,
                rate: SAMPLE_RATE,
                channels: CHANNELS as u8,
            };
            // ~25 ms target latency (4800 bytes), 10 ms min request (1920 bytes)
            let attr = PaBufferAttr {
                maxlength: u32::MAX,
                tlength: (SAMPLE_RATE * 4 * 25) / 1000,
                prebuf: u32::MAX,
                minreq: (CHUNK_SAMPLES * 2) as u32,
                fragsize: u32::MAX,
            };
            let mut err: c_int = 0;
            let handle = new_fn(
                ptr::null(),
                c"fretline".as_ptr(),
                PA_STREAM_PLAYBACK,
                ptr::null(),
                c"Fretline Gameplay".as_ptr(),
                &spec,
                ptr::null(),
                &attr,
                &mut err,
            );
            if handle.is_null() {
                return None;
            }
            Some(Self {
                lib,
                handle,
                write_fn,
                latency_fn,
                drain_fn,
                free_fn,
            })
        })();
        if result.is_none() {
            unsafe {
                dlclose(lib);
            }
        }
        result
    }

    fn write(&mut self, pcm: &[i16]) -> io::Result<()> {
        let mut err: c_int = 0;
        let rc = unsafe {
            (self.write_fn)(
                self.handle,
                pcm.as_ptr().cast(),
                std::mem::size_of_val(pcm),
                &mut err,
            )
        };
        if rc < 0 {
            Err(io::Error::other(format!("pa_simple_write failed ({err})")))
        } else {
            Ok(())
        }
    }

    fn latency_secs(&self) -> f64 {
        let mut err: c_int = 0;
        let usec = unsafe { (self.latency_fn)(self.handle, &mut err) };
        if err != 0 || usec == u64::MAX {
            0.025
        } else {
            usec as f64 / 1_000_000.0
        }
    }

    fn drain(&mut self) {
        let mut err: c_int = 0;
        unsafe {
            let _ = (self.drain_fn)(self.handle, &mut err);
        }
    }
}

impl Drop for PulseSink {
    fn drop(&mut self) {
        unsafe {
            (self.free_fn)(self.handle);
            dlclose(self.lib);
        }
    }
}

const SND_PCM_STREAM_PLAYBACK: c_int = 0;
const SND_PCM_FORMAT_S16_LE: c_int = 2;
const SND_PCM_ACCESS_RW_INTERLEAVED: c_int = 3;

type SndPcmOpenFn = unsafe extern "C" fn(*mut *mut c_void, *const c_char, c_int, c_int) -> c_int;
type SndPcmSetParamsFn =
    unsafe extern "C" fn(*mut c_void, c_int, c_int, c_uint, c_uint, c_int, c_uint) -> c_int;
type SndPcmWriteiFn = unsafe extern "C" fn(*mut c_void, *const c_void, c_ulong) -> c_long;
type SndPcmRecoverFn = unsafe extern "C" fn(*mut c_void, c_int, c_int) -> c_int;
type SndPcmDelayFn = unsafe extern "C" fn(*mut c_void, *mut c_long) -> c_int;
type SndPcmDrainFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type SndPcmCloseFn = unsafe extern "C" fn(*mut c_void) -> c_int;

struct AlsaSink {
    lib: *mut c_void,
    pcm: *mut c_void,
    writei_fn: SndPcmWriteiFn,
    recover_fn: SndPcmRecoverFn,
    delay_fn: SndPcmDelayFn,
    drain_fn: SndPcmDrainFn,
    close_fn: SndPcmCloseFn,
}

unsafe impl Send for AlsaSink {}

impl AlsaSink {
    fn open() -> Option<Self> {
        let lib = unsafe { dlopen(c"libasound.so.2".as_ptr(), RTLD_NOW | RTLD_LOCAL) };
        if lib.is_null() {
            return None;
        }
        let result = (|| unsafe {
            let open_fn: SndPcmOpenFn = load_sym(lib, c"snd_pcm_open")?;
            let set_params_fn: SndPcmSetParamsFn = load_sym(lib, c"snd_pcm_set_params")?;
            let writei_fn: SndPcmWriteiFn = load_sym(lib, c"snd_pcm_writei")?;
            let recover_fn: SndPcmRecoverFn = load_sym(lib, c"snd_pcm_recover")?;
            let delay_fn: SndPcmDelayFn = load_sym(lib, c"snd_pcm_delay")?;
            let drain_fn: SndPcmDrainFn = load_sym(lib, c"snd_pcm_drain")?;
            let close_fn: SndPcmCloseFn = load_sym(lib, c"snd_pcm_close")?;
            let mut pcm: *mut c_void = ptr::null_mut();
            if open_fn(&mut pcm, c"default".as_ptr(), SND_PCM_STREAM_PLAYBACK, 0) < 0
                || pcm.is_null()
            {
                return None;
            }
            if set_params_fn(
                pcm,
                SND_PCM_FORMAT_S16_LE,
                SND_PCM_ACCESS_RW_INTERLEAVED,
                CHANNELS as c_uint,
                SAMPLE_RATE,
                1,      // allow soft resample
                30_000, // 30 ms target buffer
            ) < 0
            {
                close_fn(pcm);
                return None;
            }
            Some(Self {
                lib,
                pcm,
                writei_fn,
                recover_fn,
                delay_fn,
                drain_fn,
                close_fn,
            })
        })();
        if result.is_none() {
            unsafe {
                dlclose(lib);
            }
        }
        result
    }

    fn write(&mut self, pcm: &[i16]) -> io::Result<()> {
        let mut offset = 0usize;
        let total_frames = pcm.len() / CHANNELS;
        while offset < total_frames {
            let ptr = unsafe { pcm.as_ptr().add(offset * CHANNELS) };
            let remaining = (total_frames - offset) as c_ulong;
            let rc = unsafe { (self.writei_fn)(self.pcm, ptr.cast(), remaining) };
            if rc < 0 {
                let rec = unsafe { (self.recover_fn)(self.pcm, rc as c_int, 1) };
                if rec < 0 {
                    return Err(io::Error::other(format!("snd_pcm_writei failed ({rec})")));
                }
            } else {
                offset += rc as usize;
            }
        }
        Ok(())
    }

    fn latency_secs(&self) -> f64 {
        let mut delay: c_long = 0;
        let rc = unsafe { (self.delay_fn)(self.pcm, &mut delay) };
        if rc < 0 || delay < 0 {
            0.03
        } else {
            delay as f64 / f64::from(SAMPLE_RATE)
        }
    }

    fn drain(&mut self) {
        unsafe {
            let _ = (self.drain_fn)(self.pcm);
        }
    }
}

impl Drop for AlsaSink {
    fn drop(&mut self) {
        unsafe {
            (self.close_fn)(self.pcm);
            dlclose(self.lib);
        }
    }
}

enum AudioSink {
    Pulse(PulseSink),
    Alsa(AlsaSink),
}

impl AudioSink {
    fn open() -> Option<Self> {
        if std::env::var("FRETLINE_AUDIO")
            .ok()
            .is_some_and(|v| v.eq_ignore_ascii_case("ffplay"))
        {
            return None;
        }
        if std::env::var("SDL_AUDIODRIVER")
            .ok()
            .is_some_and(|v| v.eq_ignore_ascii_case("dummy"))
        {
            return None;
        }
        if let Some(p) = PulseSink::open() {
            return Some(Self::Pulse(p));
        }
        AlsaSink::open().map(Self::Alsa)
    }

    fn write(&mut self, pcm: &[i16]) -> io::Result<()> {
        match self {
            Self::Pulse(p) => p.write(pcm),
            Self::Alsa(a) => a.write(pcm),
        }
    }

    fn latency_secs(&self) -> f64 {
        match self {
            Self::Pulse(p) => p.latency_secs(),
            Self::Alsa(a) => a.latency_secs(),
        }
    }

    fn drain(&mut self) {
        match self {
            Self::Pulse(p) => p.drain(),
            Self::Alsa(a) => a.drain(),
        }
    }
}

// ---------------------------------------------------------------------------
// Synchronized ffmpeg PCM pipe decoders & mixer thread
// ---------------------------------------------------------------------------

struct PcmPipe {
    child: Child,
    stdout: ChildStdout,
    eof: bool,
    raw: Vec<u8>,
}

impl PcmPipe {
    fn spawn(
        audio: &SongAudio,
        files: &[String],
        start: f64,
        end: Option<f64>,
    ) -> io::Result<Self> {
        let mut cmd = audio.decode_pcm_command(files, start, end);
        let mut child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("missing ffmpeg stdout pipe"))?;
        Ok(Self {
            child,
            stdout,
            eof: false,
            raw: vec![0u8; CHUNK_SAMPLES * 2],
        })
    }

    /// Read one chunk of `CHUNK_SAMPLES` i16 values (zero-filling after EOF). Returns `true` if any non-EOF bytes were read.
    fn read_chunk(&mut self, dst: &mut [i16]) -> io::Result<bool> {
        if self.eof {
            dst.fill(0);
            return Ok(false);
        }
        let mut filled = 0usize;
        while filled < self.raw.len() {
            match self.stdout.read(&mut self.raw[filled..]) {
                Ok(0) => {
                    self.eof = true;
                    break;
                }
                Ok(n) => filled += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        if filled == 0 {
            dst.fill(0);
            return Ok(false);
        }
        // Zero any partial tail on final EOF chunk.
        self.raw[filled..].fill(0);
        let (pairs, _) = self.raw.as_chunks::<2>();
        for (sample, &bytes) in dst.iter_mut().zip(pairs) {
            *sample = i16::from_le_bytes(bytes);
        }
        Ok(true)
    }
}

impl Drop for PcmPipe {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub struct LiveMixer {
    pub clock: AudioClock,
    pub control: MixerControl,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<io::Result<()>>>,
}

impl LiveMixer {
    /// Try to start native low-latency stem-mixed playback for a local song.
    /// Returns `None` when native audio isn't available or disabled (caller falls back to `ffplay`).
    pub fn try_start(
        audio: &SongAudio,
        plan: &StemPlan,
        start: f64,
        end: Option<f64>,
    ) -> Option<Self> {
        let mut sink = AudioSink::open()?;
        let mut backing_pipe = if plan.backing.is_empty() {
            None
        } else {
            Some(PcmPipe::spawn(audio, &plan.backing, start, end).ok()?)
        };
        let mut stem_pipes = Vec::with_capacity(plan.controllable.len());
        let mut has_stem = [false; MAX_PLAYERS];
        for (file, owners) in &plan.controllable {
            let pipe = PcmPipe::spawn(audio, std::slice::from_ref(file), start, end).ok()?;
            for &p in owners {
                if let Some(slot) = has_stem.get_mut(p) {
                    *slot = true;
                }
            }
            stem_pipes.push((pipe, owners.clone()));
        }
        let stem_mute_enabled = std::env::var("FRETLINE_NO_STEM_MUTE")
            .map(|v| v != "1" && !v.eq_ignore_ascii_case("true"))
            .unwrap_or(true);
        let control = MixerControl::new(has_stem, stem_mute_enabled);
        let shared = Arc::clone(&control.shared);
        let clock = AudioClock::new();
        let clock_writer = clock.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);

        let worker = thread::spawn(move || {
            let mut backing_buf = vec![0i16; CHUNK_SAMPLES];
            let mut stem_bufs: Vec<Vec<i16>> = (0..stem_pipes.len())
                .map(|_| vec![0i16; CHUNK_SAMPLES])
                .collect();
            let mut gains = vec![1.0f32; stem_pipes.len()];
            let mut mix_out = vec![0i16; CHUNK_SAMPLES];
            let mut clunk = ClunkSynth::default();
            let mut last_clunk = shared.clunk_seq.load(Ordering::Relaxed);
            let mut frames_written: u64 = 0;

            let res = (|| -> io::Result<()> {
                while !stop_flag.load(Ordering::Relaxed) {
                    let mut any_data = false;
                    if let Some(bp) = &mut backing_pipe {
                        any_data |= bp.read_chunk(&mut backing_buf)?;
                    } else {
                        backing_buf.fill(0);
                    }
                    for ((pipe, _), buf) in stem_pipes.iter_mut().zip(stem_bufs.iter_mut()) {
                        any_data |= pipe.read_chunk(buf)?;
                    }
                    if !any_data {
                        break;
                    }
                    let seq = shared.clunk_seq.load(Ordering::Relaxed);
                    if seq != last_clunk {
                        last_clunk = seq;
                        clunk.trigger();
                    }
                    let mut stem_views: Vec<(&[i16], f32)> = Vec::with_capacity(stem_pipes.len());
                    for ((_, owners), buf) in stem_pipes.iter().zip(stem_bufs.iter()) {
                        // If two co-op players share one stem, keep it audible unless all owners are muted.
                        let all_muted = !owners.is_empty()
                            && owners.iter().all(|&p| {
                                shared
                                    .muted
                                    .get(p)
                                    .is_some_and(|m| m.load(Ordering::Relaxed))
                            });
                        let target = if all_muted { 0.0 } else { 1.0 };
                        stem_views.push((buf.as_slice(), target));
                    }
                    mix_chunk(
                        &backing_buf,
                        &stem_views,
                        &mut gains,
                        &mut clunk,
                        &mut mix_out,
                    );
                    sink.write(&mix_out)?;
                    frames_written += CHUNK_FRAMES as u64;
                    let written_secs = frames_written as f64 / f64::from(SAMPLE_RATE);
                    let played_secs = (written_secs - sink.latency_secs()).max(0.0);
                    clock_writer.update(ClockAnchor {
                        song_secs: start + played_secs,
                        at: Instant::now(),
                    });
                }
                if !stop_flag.load(Ordering::Relaxed) {
                    sink.drain();
                }
                Ok(())
            })();
            clock_writer.close();
            res
        });

        Some(Self {
            clock,
            control,
            stop,
            worker: Some(worker),
        })
    }

    pub fn shutdown(mut self) -> Result<(), String> {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.worker.take() {
            match handle.join() {
                Ok(Ok(())) => Ok(()),
                Ok(Err(e)) => Err(e.to_string()),
                Err(_) => Err("audio mixer thread panicked".into()),
            }
        } else {
            Ok(())
        }
    }
}

impl Drop for LiveMixer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mix_chunk_ramps_stem_gain_smoothly_without_clicks_and_sums_clunk() {
        let backing = vec![1000i16; CHUNK_SAMPLES];
        let stem = vec![2000i16; CHUNK_SAMPLES];
        let mut gains = [1.0f32];
        let mut clunk = ClunkSynth::default();
        let mut out = vec![0i16; CHUNK_SAMPLES];

        // Ramp down from 1.0 toward 0.0 over 480 frames (10 ms of a 15 ms ramp).
        mix_chunk(&backing, &[(&stem, 0.0)], &mut gains, &mut clunk, &mut out);
        // First sample should still be close to 3000, last sample well on its way down to 1000.
        assert!(out[0] > 2900);
        assert!(out[CHUNK_SAMPLES - 1] < 1800 && out[CHUNK_SAMPLES - 1] > 1500);
        assert!(gains[0] > 0.30 && gains[0] < 0.36);

        // One more chunk completes the ramp cleanly to exact backing-only level (1000).
        mix_chunk(&backing, &[(&stem, 0.0)], &mut gains, &mut clunk, &mut out);
        assert_eq!(gains[0], 0.0);
        assert_eq!(out[CHUNK_SAMPLES - 1], 1000);

        // Triggering the muted-string clunk adds audible non-zero perturbation that decays cleanly.
        clunk.trigger();
        let silent = vec![0i16; CHUNK_SAMPLES];
        mix_chunk(&silent, &[], &mut [], &mut clunk, &mut out);
        let peak = out.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
        assert!(peak > 500, "clunk peak too quiet: {peak}");
    }
}
