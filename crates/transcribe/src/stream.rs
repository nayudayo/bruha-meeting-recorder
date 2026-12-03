//! The audio side of the live transcript: what turns the recorder's two tracks into speech chunks
//! a model can take, with no model in the loop.
//!
//! The recorder hands over each track as 48 kHz mono PCM on its own clock (silence already fills a
//! mic gap, pauses are already cut out). [`Collector`] lines the two tracks up by sample index, mixes
//! them the way the finished mix does, brings the result down to 16 kHz, and lets [`Chunker`] cut it
//! into stretches of speech of at most [`MAX_CHUNK_MS`].
//!
//! **Why the chunker gates on loudness, not on Silero.** whisper-rs 0.16 does expose Silero as a
//! standalone context, but it scores a whole buffer per call and keeps no state between calls, so
//! feeding it a live stream would mean re-scoring a growing window or cutting it blind. A loudness
//! gate with an adaptive noise floor decides frame by frame, needs no model file (the tests run
//! anywhere), and only has to find pauses worth cutting at. Silero still runs inside whisper.cpp on
//! every chunk (see `whisper::LiveEngine`), so a chunk's quiet stretches stay out of the model.

use std::collections::VecDeque;
use std::sync::atomic::AtomicBool;

use recorder_core::mix::{MIX_GAIN, SAMPLE_RATE, limit};

use crate::decode::{Down16k, WHISPER_RATE};
use crate::{Segment, TranscribeError};

/// The longest stretch handed to the model at once.
pub const MAX_CHUNK_MS: u64 = 15_000;

const FRAME_SAMPLES: usize = (WHISPER_RATE as usize) * 30 / 1000;
const FRAME_MS: u64 = 30;
/// Audio kept from before the first loud frame, so a quiet onset is not clipped.
const PREROLL_FRAMES: usize = 7;
/// A stretch shorter than this is a click or a cough, not speech worth a model run.
const MIN_SPEECH_MS: u64 = 300;
/// Quiet this long ends a chunk.
const HANGOVER_FRAMES: u32 = 20;
/// Once a chunk is this long, a shorter pause already ends it, so the 15 s cut seldom lands mid-word.
const SOFT_CUT_AFTER_MS: u64 = 10_000;
const SOFT_PAUSE_FRAMES: u32 = 7;
/// Trailing quiet kept on a finished chunk.
const TAIL_FRAMES: u32 = 5;
/// Frames louder than this (dBFS) can be speech, whatever the noise floor says.
const ABS_FLOOR_DB: f32 = -50.0;
/// How far above the tracked noise floor a frame must be to count as speech.
const MARGIN_DB: f32 = 12.0;
const NOISE_START_DB: f32 = -60.0;
/// How fast the noise floor creeps up on quiet frames (per frame).
const NOISE_RISE: f32 = 0.02;
/// One track may trail the other by this much before the mix goes on without it.
const MAX_SKEW_SAMPLES: u64 = (SAMPLE_RATE as u64) * 3 / 2;

/// A stretch of speech at 16 kHz mono, placed on the recording's clock.
#[derive(Clone, PartialEq)]
pub struct Chunk {
    pub start_ms: u64,
    pub samples: Vec<f32>,
}

/// Prints the span, never the samples: a failed assertion must stay readable.
impl std::fmt::Debug for Chunk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Chunk({}..{} ms)", self.start_ms, self.end_ms())
    }
}

impl Chunk {
    pub fn duration_ms(&self) -> u64 {
        self.samples.len() as u64 * 1000 / u64::from(WHISPER_RATE)
    }

    pub fn end_ms(&self) -> u64 {
        self.start_ms + self.duration_ms()
    }
}

/// What turns one chunk into text. The real one is `whisper::LiveEngine`; the tests use fakes.
/// Segment times are on the recording's clock (the chunk's start already added).
pub trait Recognizer {
    fn recognize(&mut self, chunk: &Chunk, cancel: &AtomicBool) -> Result<Vec<Segment>, TranscribeError>;
}

fn db_of(frame: &[f32]) -> f32 {
    let mean_square = frame.iter().map(|s| s * s).sum::<f32>() / frame.len().max(1) as f32;
    10.0 * mean_square.max(1e-12).log10()
}

struct OpenChunk {
    /// Index (in 16 kHz samples) of `buf[0]` in the whole stream.
    start_sample: u64,
    buf: Vec<f32>,
    speech_frames: u32,
    quiet_run: u32,
}

/// Cuts a 16 kHz stream into speech chunks.
pub struct Chunker {
    origin_ms: u64,
    partial: Vec<f32>,
    frames_seen: u64,
    history: VecDeque<f32>,
    open: Option<OpenChunk>,
    noise_db: f32,
}

impl Chunker {
    /// `origin_ms` is where the stream's first sample sits on the recording's clock.
    pub fn new(origin_ms: u64) -> Self {
        Self {
            origin_ms,
            partial: Vec::new(),
            frames_seen: 0,
            history: VecDeque::new(),
            open: None,
            noise_db: NOISE_START_DB,
        }
    }

    /// Where the stream has got to, on the recording's clock.
    pub fn head_ms(&self) -> u64 {
        self.origin_ms + self.frames_seen * FRAME_MS
    }

    pub fn push(&mut self, samples: &[f32]) -> Vec<Chunk> {
        self.partial.extend_from_slice(samples);
        let whole = self.partial.len() / FRAME_SAMPLES * FRAME_SAMPLES;
        let frames: Vec<f32> = self.partial.drain(..whole).collect();
        frames
            .chunks_exact(FRAME_SAMPLES)
            .filter_map(|frame| self.process(frame))
            .collect()
    }

    /// The end of the stream: closes the chunk in progress, if it holds enough speech.
    pub fn flush(&mut self) -> Option<Chunk> {
        let mut last = None;
        if !self.partial.is_empty() {
            let mut frame = std::mem::take(&mut self.partial);
            frame.resize(FRAME_SAMPLES, 0.0);
            last = self.process(&frame);
        }
        last.or_else(|| self.close())
    }

    fn is_speech(&mut self, frame: &[f32]) -> bool {
        let db = db_of(frame);
        let speech = db > ABS_FLOOR_DB.max(self.noise_db + MARGIN_DB);
        if db < self.noise_db {
            self.noise_db = db;
        } else if !speech {
            self.noise_db += NOISE_RISE * (db - self.noise_db);
        }
        speech
    }

    fn process(&mut self, frame: &[f32]) -> Option<Chunk> {
        let index = self.frames_seen;
        self.frames_seen += 1;
        let speech = self.is_speech(frame);
        let Some(open) = self.open.as_mut() else {
            if speech {
                let mut buf: Vec<f32> = self.history.drain(..).collect();
                let start_sample = index * FRAME_SAMPLES as u64 - buf.len() as u64;
                buf.extend_from_slice(frame);
                self.open = Some(OpenChunk { start_sample, buf, speech_frames: 1, quiet_run: 0 });
            } else {
                self.history.extend(frame.iter().copied());
                let keep = PREROLL_FRAMES * FRAME_SAMPLES;
                while self.history.len() > keep {
                    self.history.pop_front();
                }
            }
            return None;
        };
        open.buf.extend_from_slice(frame);
        if speech {
            open.speech_frames += 1;
            open.quiet_run = 0;
        } else {
            open.quiet_run += 1;
        }
        let length_ms = open.buf.len() as u64 * 1000 / u64::from(WHISPER_RATE);
        let pause_that_ends_it = if length_ms >= SOFT_CUT_AFTER_MS { SOFT_PAUSE_FRAMES } else { HANGOVER_FRAMES };
        if open.quiet_run >= pause_that_ends_it || length_ms >= MAX_CHUNK_MS {
            return self.close();
        }
        None
    }

    fn close(&mut self) -> Option<Chunk> {
        self.history.clear();
        let mut open = self.open.take()?;
        if u64::from(open.speech_frames) * FRAME_MS < MIN_SPEECH_MS {
            return None;
        }
        let extra_quiet = open.quiet_run.saturating_sub(TAIL_FRAMES) as usize * FRAME_SAMPLES;
        open.buf.truncate(open.buf.len() - extra_quiet);
        Some(Chunk {
            start_ms: self.origin_ms + open.start_sample * 1000 / u64::from(WHISPER_RATE),
            samples: open.buf,
        })
    }
}

/// One track's samples waiting to be mixed. `start` is the sample index of `buf[0]`.
#[derive(Default)]
struct TrackBuf {
    start: u64,
    buf: VecDeque<f32>,
}

impl TrackBuf {
    fn end(&self) -> u64 {
        self.start + self.buf.len() as u64
    }

    /// Drops everything before sample index `to`.
    fn advance(&mut self, to: u64) {
        if self.start >= to {
            return;
        }
        let n = ((to - self.start) as usize).min(self.buf.len());
        self.buf.drain(..n);
        self.start = to;
    }
}

/// Lines up and mixes the recorder's tracks by sample index at 48 kHz.
///
/// Every message carries the index of its first sample on the track's own clock, so a message the
/// recorder dropped under load shows up as a jump and is filled with silence, never as a shift. A
/// track that falls more than 1.5 s behind the other no longer holds the mix back: its missing part
/// is silence, and samples that arrive late for time already mixed are dropped.
pub struct TrackMixer {
    tracks: Vec<TrackBuf>,
    emitted: u64,
}

impl TrackMixer {
    /// `origin` is the sample index the mix starts at.
    pub fn new(tracks: usize, origin: u64) -> Self {
        let mut buffers = Vec::with_capacity(tracks);
        buffers.resize_with(tracks, || TrackBuf { start: origin, buf: VecDeque::new() });
        Self { tracks: buffers, emitted: origin }
    }

    pub fn push(&mut self, track: usize, start: u64, samples: &[f32]) {
        let emitted = self.emitted;
        let buffer = self.tracks.get_mut(track).expect("the mixer was built for this track");
        let (start, samples) = if start < emitted {
            let skip = ((emitted - start) as usize).min(samples.len());
            (emitted, &samples[skip..])
        } else {
            (start, samples)
        };
        if samples.is_empty() {
            return;
        }
        if buffer.buf.is_empty() {
            buffer.start = start;
        } else {
            let end = buffer.end();
            if start < end {
                let skip = ((end - start) as usize).min(samples.len());
                buffer.buf.extend(samples[skip..].iter().copied());
                return;
            }
            buffer.buf.extend(std::iter::repeat_n(0.0, (start - end) as usize));
        }
        buffer.buf.extend(samples.iter().copied());
    }

    /// The mixed samples every track has reached (or, for a track too far behind, the part the
    /// other one has).
    pub fn drain_ready(&mut self) -> Vec<f32> {
        let ends = self.tracks.iter().map(|t| t.end().max(self.emitted));
        let (min_end, max_end) = ends.fold((u64::MAX, 0), |(lo, hi), e| (lo.min(e), hi.max(e)));
        let to = if max_end.saturating_sub(min_end) > MAX_SKEW_SAMPLES { max_end - MAX_SKEW_SAMPLES } else { min_end };
        self.mix_to(to)
    }

    /// Everything left, with silence where a track is short.
    pub fn drain_all(&mut self) -> Vec<f32> {
        let to = self.tracks.iter().map(TrackBuf::end).max().unwrap_or(self.emitted).max(self.emitted);
        self.mix_to(to)
    }

    fn mix_to(&mut self, to: u64) -> Vec<f32> {
        if to <= self.emitted {
            return Vec::new();
        }
        let n = (to - self.emitted) as usize;
        let mut sum = vec![0.0f32; n];
        for track in &self.tracks {
            if track.start >= to {
                continue;
            }
            let offset = track.start.saturating_sub(self.emitted) as usize;
            for (slot, sample) in sum[offset..].iter_mut().zip(track.buf.iter()) {
                *slot += sample;
            }
        }
        let gain = if self.tracks.len() > 1 { MIX_GAIN } else { 1.0 };
        for sample in &mut sum {
            *sample = limit(*sample * gain);
        }
        for track in &mut self.tracks {
            track.advance(to);
        }
        self.emitted = to;
        sum
    }
}

/// Recorder tracks in, speech chunks out.
pub struct Collector {
    mixer: TrackMixer,
    down: Option<Down16k>,
    chunker: Chunker,
}

impl Collector {
    /// `tracks` is how many tracks will be pushed (indexes `0..tracks`); `origin` is the 48 kHz
    /// sample index of the recording where the live transcript starts (0 for a whole recording).
    pub fn new(tracks: usize, origin: u64) -> Result<Self, TranscribeError> {
        Ok(Self {
            mixer: TrackMixer::new(tracks, origin),
            down: Some(Down16k::new()?),
            chunker: Chunker::new(origin * 1000 / u64::from(SAMPLE_RATE)),
        })
    }

    /// Where the audio has got to, on the recording's clock.
    pub fn head_ms(&self) -> u64 {
        self.chunker.head_ms()
    }

    pub fn push(&mut self, track: usize, start: u64, samples: &[f32]) -> Result<Vec<Chunk>, TranscribeError> {
        self.mixer.push(track, start, samples);
        let mixed = self.mixer.drain_ready();
        self.feed(&mixed)
    }

    /// The end of the recording: mixes what is left and closes the last chunk.
    pub fn finish(&mut self) -> Result<Vec<Chunk>, TranscribeError> {
        let rest = self.mixer.drain_all();
        let mut chunks = self.feed(&rest)?;
        if let Some(down) = self.down.take() {
            let tail = down.finish()?;
            chunks.extend(self.chunker.push(&tail));
        }
        chunks.extend(self.chunker.flush());
        Ok(chunks)
    }

    fn feed(&mut self, mixed: &[f32]) -> Result<Vec<Chunk>, TranscribeError> {
        let Some(down) = self.down.as_mut() else {
            return Ok(Vec::new());
        };
        down.feed(mixed)?;
        let out = down.drain_output();
        Ok(self.chunker.push(&out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: usize = WHISPER_RATE as usize;

    /// Loud voiced-sounding signal: three partials, about -17 dBFS.
    fn speech(ms: usize) -> Vec<f32> {
        (0..RATE * ms / 1000)
            .map(|i| {
                let t = i as f32 / RATE as f32;
                let tau = 2.0 * std::f32::consts::PI;
                0.15 * (tau * 180.0 * t).sin() + 0.1 * (tau * 360.0 * t).sin() + 0.05 * (tau * 900.0 * t).sin()
            })
            .collect()
    }

    fn quiet(ms: usize) -> Vec<f32> {
        // About -66 dBFS of deterministic hiss.
        let mut x: u32 = 0x1234_5678;
        (0..RATE * ms / 1000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                ((x % 2000) as f32 / 1000.0 - 1.0) * 0.0007
            })
            .collect()
    }

    fn feed_all(chunker: &mut Chunker, audio: &[f32]) -> Vec<Chunk> {
        let mut chunks = chunker.push(audio);
        chunks.extend(chunker.flush());
        chunks
    }

    #[test]
    fn silence_alone_makes_no_chunk() {
        let mut c = Chunker::new(0);
        assert!(feed_all(&mut c, &quiet(5_000)).is_empty());
    }

    #[test]
    fn one_utterance_between_silences_is_one_chunk_placed_where_it_was_said() {
        let mut audio = quiet(1_000);
        audio.extend(speech(2_000));
        audio.extend(quiet(3_000));
        let chunks = feed_all(&mut Chunker::new(0), &audio);
        assert_eq!(chunks.len(), 1, "{chunks:?}");
        let chunk = &chunks[0];
        // The speech runs 1000..3000 ms; the chunk starts a little before it and ends a little after.
        assert!((700..=1_000).contains(&chunk.start_ms), "{}", chunk.start_ms);
        assert!((3_000..=3_400).contains(&chunk.end_ms()), "{}", chunk.end_ms());
    }

    #[test]
    fn a_pause_longer_than_the_hangover_splits_two_utterances() {
        let mut audio = speech(1_500);
        audio.extend(quiet(1_000));
        audio.extend(speech(1_500));
        let chunks = feed_all(&mut Chunker::new(0), &audio);
        assert_eq!(chunks.len(), 2, "{chunks:?}");
        assert!(chunks[0].end_ms() <= chunks[1].start_ms);
        assert!(chunks[1].start_ms >= 2_200, "{}", chunks[1].start_ms);
    }

    #[test]
    fn a_short_pause_inside_a_sentence_does_not_split_it() {
        let mut audio = speech(1_500);
        audio.extend(quiet(300));
        audio.extend(speech(1_500));
        assert_eq!(feed_all(&mut Chunker::new(0), &audio).len(), 1);
    }

    #[test]
    fn a_blip_shorter_than_the_minimum_is_dropped() {
        let mut audio = quiet(1_000);
        audio.extend(speech(120));
        audio.extend(quiet(2_000));
        assert!(feed_all(&mut Chunker::new(0), &audio).is_empty());
    }

    #[test]
    fn speech_that_never_stops_is_cut_at_15_seconds_with_nothing_lost_or_repeated() {
        let audio = speech(40_000);
        let chunks = feed_all(&mut Chunker::new(0), &audio);
        assert!(chunks.len() >= 3, "{}", chunks.len());
        for chunk in &chunks {
            assert!(chunk.duration_ms() <= MAX_CHUNK_MS, "{}", chunk.duration_ms());
        }
        for pair in chunks.windows(2) {
            assert_eq!(pair[0].end_ms(), pair[1].start_ms, "chunks must meet exactly");
        }
        let total: u64 = chunks.iter().map(Chunk::duration_ms).sum();
        // The last partial frame is padded to a whole one, so the total may run 30 ms over.
        assert!((39_900..=40_050).contains(&total), "{total}");
    }

    #[test]
    fn a_long_chunk_ends_early_at_a_short_pause() {
        let mut audio = speech(11_000);
        audio.extend(quiet(300));
        audio.extend(speech(4_000));
        let chunks = feed_all(&mut Chunker::new(0), &audio);
        assert_eq!(chunks.len(), 2, "{chunks:?}");
        assert!(chunks[0].duration_ms() < 12_000, "cut at the pause, not at 15 s: {}", chunks[0].duration_ms());
    }

    #[test]
    fn pushing_in_odd_pieces_gives_the_same_chunks_as_one_push() {
        let mut audio = quiet(500);
        audio.extend(speech(2_000));
        audio.extend(quiet(1_500));
        audio.extend(speech(1_000));
        audio.extend(quiet(800));
        let whole = feed_all(&mut Chunker::new(0), &audio);
        let mut pieces = Chunker::new(0);
        let mut got = Vec::new();
        for part in audio.chunks(777) {
            got.extend(pieces.push(part));
        }
        got.extend(pieces.flush());
        assert_eq!(whole, got);
        assert_eq!(whole.len(), 2);
    }

    #[test]
    fn flush_closes_a_chunk_that_was_still_open() {
        let mut c = Chunker::new(0);
        assert!(c.push(&speech(2_000)).is_empty());
        let last = c.flush().expect("the open chunk");
        assert!(last.duration_ms() >= 1_900);
        assert!(c.flush().is_none());
    }

    #[test]
    fn times_are_on_the_recording_clock_from_the_origin() {
        let mut audio = quiet(500);
        audio.extend(speech(1_500));
        audio.extend(quiet(1_000));
        let chunks = feed_all(&mut Chunker::new(60_000), &audio);
        assert_eq!(chunks.len(), 1);
        assert!((60_200..=60_500).contains(&chunks[0].start_ms), "{}", chunks[0].start_ms);
    }

    #[test]
    fn a_steady_low_hum_is_not_speech() {
        let hum: Vec<f32> = (0..RATE * 6).map(|i| 0.004 * (i as f32 * 0.05).sin()).collect();
        assert!(feed_all(&mut Chunker::new(0), &hum).is_empty());
    }

    fn tone48(ms: usize, level: f32) -> Vec<f32> {
        (0..48 * ms).map(|i| level * (i as f32 * 0.1).sin()).collect()
    }

    #[test]
    fn two_tracks_in_step_mix_like_the_finished_mix() {
        let mut m = TrackMixer::new(2, 0);
        let a = vec![0.2f32; 1_000];
        let b = vec![0.1f32; 1_000];
        m.push(0, 0, &a);
        assert!(m.drain_ready().is_empty(), "the other track has not reached it");
        m.push(1, 0, &b);
        let out = m.drain_ready();
        assert_eq!(out.len(), 1_000);
        let want = limit((0.2 + 0.1) * MIX_GAIN);
        assert!(out.iter().all(|s| (s - want).abs() < 1e-6), "{} vs {want}", out[0]);
    }

    #[test]
    fn a_single_track_passes_through_without_the_two_track_gain() {
        let mut m = TrackMixer::new(1, 0);
        m.push(0, 0, &[0.3; 480]);
        assert_eq!(m.drain_ready(), vec![0.3; 480]);
    }

    #[test]
    fn a_dropped_message_is_silence_in_place_not_a_shift() {
        let mut m = TrackMixer::new(1, 0);
        m.push(0, 0, &[0.3; 100]);
        m.push(0, 300, &[0.3; 100]); // samples 100..300 never arrived
        let out = m.drain_ready();
        assert_eq!(out.len(), 400);
        assert!(out[100..300].iter().all(|s| *s == 0.0));
        assert!(out[..100].iter().all(|s| *s == 0.3) && out[300..].iter().all(|s| *s == 0.3));
    }

    #[test]
    fn a_track_that_stalls_does_not_hold_the_mix_forever_and_its_late_samples_are_dropped() {
        let mut m = TrackMixer::new(2, 0);
        m.push(0, 0, &vec![0.2; 48_000 * 3]);
        let out = m.drain_ready();
        assert_eq!(out.len() as u64, 48_000 * 3 - MAX_SKEW_SAMPLES, "mixed up to 1.5 s behind the leader");
        // The stalled track wakes with data for time already mixed: that part is dropped, the rest kept.
        m.push(1, 0, &vec![0.1; 48_000 * 3]);
        let rest = m.drain_ready();
        assert_eq!(rest.len() as u64, MAX_SKEW_SAMPLES);
        let want = limit((0.2 + 0.1) * MIX_GAIN);
        assert!(rest.iter().all(|s| (s - want).abs() < 1e-6));
    }

    #[test]
    fn drain_all_mixes_a_short_track_as_silence() {
        let mut m = TrackMixer::new(2, 0);
        m.push(0, 0, &[0.2; 1_000]);
        m.push(1, 0, &[0.1; 400]);
        assert_eq!(m.drain_ready().len(), 400);
        let rest = m.drain_all();
        assert_eq!(rest.len(), 600);
        assert!(rest.iter().all(|s| (s - limit(0.2 * MIX_GAIN)).abs() < 1e-6));
    }

    #[test]
    fn a_mixer_that_starts_mid_recording_ignores_samples_from_before_its_origin() {
        let mut m = TrackMixer::new(1, 500);
        m.push(0, 400, &[0.3; 300]); // 400..700: the first 100 are before the origin
        assert_eq!(m.drain_ready().len(), 200);
    }

    #[test]
    fn the_collector_turns_two_tracks_into_a_chunk_at_the_right_time() {
        let mut c = Collector::new(2, 0).unwrap();
        let mic: Vec<f32> = [tone48(1_000, 0.0), tone48(2_000, 0.25), tone48(2_000, 0.0)].concat();
        let meeting = vec![0.0f32; mic.len()];
        let mut chunks = Vec::new();
        // Both tracks arrive in 20 ms messages, the mic first each time.
        for (i, (m, g)) in mic.chunks(960).zip(meeting.chunks(960)).enumerate() {
            let start = (i * 960) as u64;
            chunks.extend(c.push(0, start, m).unwrap());
            chunks.extend(c.push(1, start, g).unwrap());
        }
        chunks.extend(c.finish().unwrap());
        assert_eq!(chunks.len(), 1, "{chunks:?}");
        assert!((700..=1_100).contains(&chunks[0].start_ms), "{}", chunks[0].start_ms);
        assert!((3_000..=3_400).contains(&chunks[0].end_ms()), "{}", chunks[0].end_ms());
        assert!(c.head_ms() >= 4_900, "{}", c.head_ms());
    }

    #[test]
    fn a_collector_with_one_track_dead_still_finds_the_speech_of_the_other() {
        let mut c = Collector::new(2, 0).unwrap();
        let audio: Vec<f32> = [tone48(500, 0.0), tone48(2_000, 0.25), tone48(1_500, 0.0)].concat();
        let mut chunks = Vec::new();
        for (i, part) in audio.chunks(960).enumerate() {
            chunks.extend(c.push(0, (i * 960) as u64, part).unwrap());
        }
        chunks.extend(c.finish().unwrap());
        assert_eq!(chunks.len(), 1, "{chunks:?}");
        assert!(chunks[0].duration_ms() >= 1_900, "{}", chunks[0].duration_ms());
    }
}
