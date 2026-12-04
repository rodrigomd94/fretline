//! Zero-dependency native Linux stem mixer (PulseAudio/PipeWire + ALSA via `dlopen`)
//! backed by synchronized `ffmpeg` PCM pipes for instant per-instrument stem muting.
use std::{
    io::{self, Read},
    process::{Child, ChildStdout, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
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
pub const SPECTRUM_BANDS: usize = 8;

/// Lock-free handle used by the gameplay loop to mute/unmute player stems, trigger miss SFX, and read live EQ bands.
#[derive(Clone)]
pub struct MixerControl {
    shared: Arc<MixerShared>,
}

struct MixerShared {
    muted: [AtomicBool; MAX_PLAYERS],
    whammy: [AtomicU8; MAX_PLAYERS],
    spectrum: [AtomicU8; SPECTRUM_BANDS],
    spectrum_active: bool,
    clunk_seq: AtomicU64,
    has_stem: [bool; MAX_PLAYERS],
    stem_mute_enabled: bool,
}

impl MixerControl {
    pub fn noop() -> Self {
        Self {
            shared: Arc::new(MixerShared {
                muted: [const { AtomicBool::new(false) }; MAX_PLAYERS],
                whammy: [const { AtomicU8::new(0) }; MAX_PLAYERS],
                spectrum: [const { AtomicU8::new(0) }; SPECTRUM_BANDS],
                spectrum_active: false,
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
                whammy: [const { AtomicU8::new(0) }; MAX_PLAYERS],
                spectrum: [const { AtomicU8::new(0) }; SPECTRUM_BANDS],
                spectrum_active: true,
                clunk_seq: AtomicU64::new(0),
                has_stem,
                stem_mute_enabled,
            }),
        }
    }

    #[inline]
    pub fn spectrum(&self) -> Option<[u8; SPECTRUM_BANDS]> {
        if !self.shared.spectrum_active {
            return None;
        }
        Some(std::array::from_fn(|i| {
            self.shared.spectrum[i].load(Ordering::Relaxed)
        }))
    }

    #[inline]
    pub fn set_muted(&self, player: usize, muted: bool) {
        if let Some(slot) = self.shared.muted.get(player) {
            slot.store(muted && self.shared.stem_mute_enabled, Ordering::Relaxed);
        }
    }

    #[inline]
    pub fn set_whammy(&self, player: usize, depth: u8) {
        if let Some(slot) = self.shared.whammy.get(player) {
            slot.store(depth.min(100), Ordering::Relaxed);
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

/// Lightweight 8-band Goertzel spectrum analyzer (~960 multiply-adds per 10 ms chunk).
struct SpectrumAnalyzer {
    coeffs: [f32; SPECTRUM_BANDS],
    smoothed: [f32; SPECTRUM_BANDS],
}

impl SpectrumAnalyzer {
    // Musical octave-spaced target frequencies (Hz) analyzed at 24 kHz (2:1 decimated mono).
    const FREQS: [f32; SPECTRUM_BANDS] =
        [80.0, 180.0, 360.0, 720.0, 1400.0, 2800.0, 5200.0, 8500.0];
    const BOOST: [f32; SPECTRUM_BANDS] = [1.0, 1.15, 1.35, 1.6, 1.9, 2.4, 3.0, 3.8];

    fn new() -> Self {
        let rate = SAMPLE_RATE as f32 * 0.5; // 24 kHz mono decimated
        let mut coeffs = [0.0f32; SPECTRUM_BANDS];
        for (i, &freq) in Self::FREQS.iter().enumerate() {
            let omega = std::f32::consts::TAU * freq / rate;
            coeffs[i] = 2.0 * omega.cos();
        }
        Self {
            coeffs,
            smoothed: [0.0; SPECTRUM_BANDS],
        }
    }

    fn analyze(&mut self, stereo_pcm: &[i16]) -> [u8; SPECTRUM_BANDS] {
        // Decimate stereo 48 kHz -> mono 24 kHz (step by 2 stereo frames = 4 samples).
        let n = stereo_pcm.len() / (CHANNELS * 2);
        if n == 0 {
            return [0; SPECTRUM_BANDS];
        }
        let inv_n = 1.0 / (n as f32 * 32768.0);
        let mut out = [0u8; SPECTRUM_BANDS];
        for b in 0..SPECTRUM_BANDS {
            let coeff = self.coeffs[b];
            let mut s1 = 0.0f32;
            let mut s2 = 0.0f32;
            for f in 0..n {
                let idx = f * 4;
                let sample = (f32::from(stereo_pcm[idx]) + f32::from(stereo_pcm[idx + 1])) * 0.5;
                let s0 = sample + coeff * s1 - s2;
                s2 = s1;
                s1 = s0;
            }
            let power = (s1 * s1 + s2 * s2 - coeff * s1 * s2).max(0.0);
            let mag = power.sqrt() * inv_n * Self::BOOST[b];
            // Log-compressed perceptual 0..100 level so quiet passages still pulse gently.
            let db_level = (1.0 + mag * 14.0).ln() / (1.0f32 + 14.0).ln();
            let target = (db_level * 100.0).clamp(0.0, 100.0);
            let prev = self.smoothed[b];
            let next = if target > prev {
                prev + (target - prev) * 0.65
            } else {
                prev * 0.80 + target * 0.20
            };
            self.smoothed[b] = next;
            out[b] = next.round().clamp(0.0, 100.0) as u8;
        }
        out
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

/// Smooth fractional-delay pitch vibrato applied to an isolated instrument stem
/// while whammying a held sustain. Zero latency & bit-exact dry bypass when idle.
struct WhammyDsp {
    buf: Vec<[f32; CHANNELS]>,
    write: usize,
    phase: f32,
    depth: f32,
}

impl WhammyDsp {
    const LEN: usize = 2048; // ~42.6 ms at 48 kHz
    const MASK: usize = Self::LEN - 1;
    const LFO_STEP: f32 = 2.0 * std::f32::consts::PI * 5.5 / SAMPLE_RATE as f32;
    const DEPTH_STEP: f32 = 1.0 / 1200.0; // ~25 ms smooth depth ramp

    fn new() -> Self {
        Self {
            buf: vec![[0.0; CHANNELS]; Self::LEN],
            write: 0,
            phase: 0.0,
            depth: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, dry: [f32; CHANNELS], target_depth: f32) -> [f32; CHANNELS] {
        self.buf[self.write] = dry;
        let w = self.write;
        self.write = (self.write + 1) & Self::MASK;

        if self.depth < target_depth {
            self.depth = (self.depth + Self::DEPTH_STEP).min(target_depth);
        } else if self.depth > target_depth {
            self.depth = (self.depth - Self::DEPTH_STEP).max(target_depth);
        }
        if self.depth <= 1e-4 {
            self.phase = 0.0;
            return dry;
        }
        self.phase += Self::LFO_STEP;
        if self.phase >= std::f32::consts::TAU {
            self.phase -= std::f32::consts::TAU;
        }
        // Modulate delay between ~5 ms and ~10.5 ms -> classic ~1-semitone whammy vibrato.
        let lfo = 0.5 - 0.5 * self.phase.cos();
        let delay = 240.0 + 260.0 * self.depth * lfo;
        let d_int = delay as usize;
        let frac = delay - d_int as f32;
        let i0 = w.wrapping_sub(d_int) & Self::MASK;
        let i1 = w.wrapping_sub(d_int + 1) & Self::MASK;
        let mix = (self.depth * 4.0).min(1.0);
        let mut out = [0.0f32; CHANNELS];
        for ch in 0..CHANNELS {
            let wet = self.buf[i0][ch] * (1.0 - frac) + self.buf[i1][ch] * frac;
            out[ch] = dry[ch] * (1.0 - mix) + wet * mix;
        }
        out
    }
}

/// Mix backing PCM + gain-ramped, whammy-modulated controllable stems + optional miss clunk into `out`.
fn mix_chunk(
    backing: &[i16],
    stems: &[(&[i16], f32, f32)],
    gains: &mut [f32],
    whammies: &mut [WhammyDsp],
    clunk: &mut ClunkSynth,
    out: &mut [i16],
) {
    let frames = out.len() / CHANNELS;
    for f in 0..frames {
        for (gain, (_, target, _)) in gains.iter_mut().zip(stems.iter()) {
            if *gain < *target {
                *gain = (*gain + RAMP_STEP).min(*target);
            } else if *gain > *target {
                *gain = (*gain - RAMP_STEP).max(*target);
            }
        }
        let sfx = clunk.next_sample();
        let base = f * CHANNELS;
        let mut sum = [
            f32::from(backing[base]) + sfx,
            f32::from(backing[base + 1]) + sfx,
        ];
        for (((pcm, _, whammy_target), &gain), dsp) in
            stems.iter().zip(gains.iter()).zip(whammies.iter_mut())
        {
            let sample = dsp.process(
                [f32::from(pcm[base]), f32::from(pcm[base + 1])],
                *whammy_target,
            );
            sum[0] += sample[0] * gain;
            sum[1] += sample[1] * gain;
        }
        out[base] = sum[0].clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
        out[base + 1] = sum[1].clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
    }
}

// ---------------------------------------------------------------------------
// Dynamic Linux audio sinks (PulseAudio/PipeWire first, ALSA fallback)
// ---------------------------------------------------------------------------

#[cfg(target_os = "linux")]
mod linux_sink {
    use super::{CHANNELS, CHUNK_SAMPLES, SAMPLE_RATE};
    use std::{
        ffi::{CStr, c_char, c_int, c_long, c_uint, c_ulong, c_void},
        io, ptr,
    };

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
    type PaSimpleWriteFn =
        unsafe extern "C" fn(*mut c_void, *const c_void, usize, *mut c_int) -> c_int;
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

    type SndPcmOpenFn =
        unsafe extern "C" fn(*mut *mut c_void, *const c_char, c_int, c_int) -> c_int;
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

    enum SinkKind {
        Pulse(PulseSink),
        Alsa(AlsaSink),
    }

    pub struct AudioSink(SinkKind);

    impl AudioSink {
        pub fn open() -> Option<Self> {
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
                return Some(Self(SinkKind::Pulse(p)));
            }
            AlsaSink::open().map(|a| Self(SinkKind::Alsa(a)))
        }

        pub fn write(&mut self, pcm: &[i16]) -> io::Result<()> {
            match &mut self.0 {
                SinkKind::Pulse(p) => p.write(pcm),
                SinkKind::Alsa(a) => a.write(pcm),
            }
        }

        pub fn latency_secs(&self) -> f64 {
            match &self.0 {
                SinkKind::Pulse(p) => p.latency_secs(),
                SinkKind::Alsa(a) => a.latency_secs(),
            }
        }

        pub fn drain(&mut self) {
            match &mut self.0 {
                SinkKind::Pulse(p) => p.drain(),
                SinkKind::Alsa(a) => a.drain(),
            }
        }
    }
}

#[cfg(target_os = "linux")]
use linux_sink::AudioSink;

#[cfg(not(target_os = "linux"))]
struct AudioSink;

#[cfg(not(target_os = "linux"))]
impl AudioSink {
    fn open() -> Option<Self> {
        None
    }

    fn write(&mut self, _pcm: &[i16]) -> io::Result<()> {
        Ok(())
    }

    fn latency_secs(&self) -> f64 {
        0.03
    }

    fn drain(&mut self) {}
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
        speed: f64,
    ) -> io::Result<Self> {
        let mut cmd = audio.decode_pcm_command(files, start, end, speed);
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
        speed: f64,
    ) -> Option<Self> {
        let speed = speed.clamp(0.5, 1.0);
        let mut sink = AudioSink::open()?;
        let mut backing_pipe = if plan.backing.is_empty() {
            None
        } else {
            Some(PcmPipe::spawn(audio, &plan.backing, start, end, speed).ok()?)
        };
        let mut stem_pipes = Vec::with_capacity(plan.controllable.len());
        let mut has_stem = [false; MAX_PLAYERS];
        for (file, owners) in &plan.controllable {
            let pipe = PcmPipe::spawn(audio, std::slice::from_ref(file), start, end, speed).ok()?;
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
            let mut whammies: Vec<WhammyDsp> =
                (0..stem_pipes.len()).map(|_| WhammyDsp::new()).collect();
            let mut mix_out = vec![0i16; CHUNK_SAMPLES];
            let mut clunk = ClunkSynth::default();
            let mut spectrum = SpectrumAnalyzer::new();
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
                    let mut stem_views: Vec<(&[i16], f32, f32)> =
                        Vec::with_capacity(stem_pipes.len());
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
                        let max_whammy = owners
                            .iter()
                            .filter_map(|&p| shared.whammy.get(p))
                            .map(|w| w.load(Ordering::Relaxed))
                            .max()
                            .unwrap_or(0);
                        let whammy_depth = if !all_muted && max_whammy > 10 {
                            f32::from(max_whammy) / 100.0
                        } else {
                            0.0
                        };
                        stem_views.push((buf.as_slice(), target, whammy_depth));
                    }
                    mix_chunk(
                        &backing_buf,
                        &stem_views,
                        &mut gains,
                        &mut whammies,
                        &mut clunk,
                        &mut mix_out,
                    );
                    let bands = spectrum.analyze(&mix_out);
                    for (slot, level) in shared.spectrum.iter().zip(bands) {
                        slot.store(level, Ordering::Relaxed);
                    }
                    sink.write(&mix_out)?;
                    frames_written += CHUNK_FRAMES as u64;
                    let written_secs = frames_written as f64 / f64::from(SAMPLE_RATE);
                    let played_secs = (written_secs - sink.latency_secs()).max(0.0);
                    clock_writer.update(ClockAnchor {
                        song_secs: start + played_secs * speed,
                        at: Instant::now(),
                        speed,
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
        let mut whammies = [WhammyDsp::new()];
        let mut clunk = ClunkSynth::default();
        let mut out = vec![0i16; CHUNK_SAMPLES];

        // Ramp down from 1.0 toward 0.0 over 480 frames (10 ms of a 15 ms ramp).
        mix_chunk(
            &backing,
            &[(&stem, 0.0, 0.0)],
            &mut gains,
            &mut whammies,
            &mut clunk,
            &mut out,
        );
        // First sample should still be close to 3000, last sample well on its way down to 1000.
        assert!(out[0] > 2900);
        assert!(out[CHUNK_SAMPLES - 1] < 1800 && out[CHUNK_SAMPLES - 1] > 1500);
        assert!(gains[0] > 0.30 && gains[0] < 0.36);

        // One more chunk completes the ramp cleanly to exact backing-only level (1000).
        mix_chunk(
            &backing,
            &[(&stem, 0.0, 0.0)],
            &mut gains,
            &mut whammies,
            &mut clunk,
            &mut out,
        );
        assert_eq!(gains[0], 0.0);
        assert_eq!(out[CHUNK_SAMPLES - 1], 1000);

        // Triggering the muted-string clunk adds audible non-zero perturbation that decays cleanly.
        clunk.trigger();
        let silent = vec![0i16; CHUNK_SAMPLES];
        mix_chunk(&silent, &[], &mut [], &mut [], &mut clunk, &mut out);
        let peak = out.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
        assert!(peak > 500, "clunk peak too quiet: {peak}");

        // Whammy DSP modulates pitch cleanly when engaged and stays bit-exact dry when idle.
        let mut dsp = WhammyDsp::new();
        assert_eq!(dsp.process([1234.0, -567.0], 0.0), [1234.0, -567.0]);
        let mut changed = false;
        for f in 0..960 {
            let s = (f as f32 * 0.08).sin() * 10_000.0;
            let wet = dsp.process([s, s], 0.85);
            if (wet[0] - s).abs() > 100.0 {
                changed = true;
            }
        }
        assert!(changed, "whammy DSP should pitch-modulate active signal");
    }

    #[test]
    fn spectrum_analyzer_detects_low_vs_high_frequency_energy() {
        let mut analyzer = SpectrumAnalyzer::new();
        let make_sine = |freq: f32| -> Vec<i16> {
            let mut buf = vec![0i16; CHUNK_SAMPLES];
            for i in 0..CHUNK_FRAMES {
                let t = i as f32 / SAMPLE_RATE as f32;
                let s = ((std::f32::consts::TAU * freq * t).sin() * 18_000.0) as i16;
                buf[i * 2] = s;
                buf[i * 2 + 1] = s;
            }
            buf
        };
        let low = make_sine(180.0);
        let mut low_bands = [0u8; SPECTRUM_BANDS];
        for _ in 0..4 {
            low_bands = analyzer.analyze(&low);
        }
        assert!(
            low_bands[1] > low_bands[6],
            "expected 180 Hz energy in band 1 > band 6: {low_bands:?}"
        );

        let mut analyzer_hi = SpectrumAnalyzer::new();
        let high = make_sine(5200.0);
        let mut hi_bands = [0u8; SPECTRUM_BANDS];
        for _ in 0..4 {
            hi_bands = analyzer_hi.analyze(&high);
        }
        assert!(
            hi_bands[6] > hi_bands[1],
            "expected 5200 Hz energy in band 6 > band 1: {hi_bands:?}"
        );
    }
}
