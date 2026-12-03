//! Mixes the mic and meeting tracks of a finished recording into one mono Opus/Ogg file.
//!
//! Both tracks already start at the recording clock's zero and run on it (the capture aligner pads
//! gaps and pause stretches the same way for each), so mixing is sample-for-sample from index 0.
//! Decode, mix and encode run in fixed blocks, so memory stays flat for a recording of any length.

use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};

use ogg::reading::PacketReader;
use opus::{Channels, Decoder};

use crate::encoder::{EncoderOpts, PartRoller};
use crate::naming::{self, TrackKind};

/// The rate every recorded and mixed part is stored at.
pub const SAMPLE_RATE: u32 = 48_000;
/// The longest frame Opus can produce (120 ms).
const MAX_FRAME_SAMPLES: usize = 5_760;
const BLOCK_SAMPLES: usize = 9_600;
const OPUS_HEAD_MIN_LEN: usize = 19;
/// -3 dB on the sum leaves room for two sources talking at once. The live transcript mixes with
/// the same gain and limiter, so it hears what the finished mix sounds like.
pub const MIX_GAIN: f32 = 0.707;
/// Below the knee the limiter does nothing; above it the signal bends toward the ceiling, which
/// sits 2 dB under full scale so the codec's own overshoot still decodes below 1.0.
const LIMIT_KNEE: f32 = 0.5;
const LIMIT_CEILING: f32 = 0.8;
const WORK_DIR_PREFIX: &str = ".mix-";

#[derive(Debug, thiserror::Error)]
pub enum MixError {
    #[error("there is no audio to mix")]
    NoInput,
    #[error("i/o error on {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{path} cannot be decoded: {reason}")]
    Corrupt { path: PathBuf, reason: String },
    /// The file ends early: empty, or cut in the middle of a page. What a crash or a killed writer
    /// leaves. Unlike [`MixError::Corrupt`] nothing in it is wrong, it is just not all there.
    #[error("{path} is cut off: {reason}")]
    Truncated { path: PathBuf, reason: String },
    #[error("writing the mixed file failed: {0}")]
    Encode(#[from] crate::Error),
}

/// A finished mix. The mix counts as done once its completion marker is written; a work folder
/// that could not be removed afterwards is reported here instead of failing the mix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MixOutcome {
    pub parts: Vec<PathBuf>,
    pub leftover_work_dir: Option<PathBuf>,
    /// Set when the mic track was missing or cut off and the mix carries silence for the rest of
    /// it. The mix itself is whole: the meeting track and the mic up to the cut are in it.
    pub mic_issue: Option<String>,
}

pub fn mix_tracks(
    mic_parts: &[PathBuf],
    meeting_parts: &[PathBuf],
    out_dir: &Path,
    base: &str,
) -> Result<MixOutcome, MixError> {
    mix_tracks_with_opts(mic_parts, meeting_parts, out_dir, base, EncoderOpts::default())
}

/// Same as [`mix_tracks`] with explicit encoder options (tests use a small part cap).
///
/// The parts are written into a work folder inside `out_dir` and renamed into place only after the
/// whole mix succeeded, then a completion marker is written last. Only [`complete_parts`] says
/// whether a set can be reused; a crash or a failed rename leaves no marker, so the set counts as
/// incomplete and the next call here replaces it.
pub fn mix_tracks_with_opts(
    mic_parts: &[PathBuf],
    meeting_parts: &[PathBuf],
    out_dir: &Path,
    base: &str,
    opts: EncoderOpts,
) -> Result<MixOutcome, MixError> {
    if mic_parts.is_empty() && meeting_parts.is_empty() {
        return Err(MixError::NoInput);
    }
    clear_stale_work_dirs(out_dir);
    let work = out_dir.join(format!("{WORK_DIR_PREFIX}{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&work).map_err(|e| MixError::Io { path: work.clone(), source: e })?;

    let written = encode_mix(mic_parts, meeting_parts, &work, base, opts)
        .and_then(|(staged, mic_issue)| publish(&staged, out_dir, base).map(|parts| (parts, mic_issue)));
    match written {
        Ok((parts, mic_issue)) => {
            Ok(MixOutcome { parts, leftover_work_dir: remove_work_dir(&work), mic_issue })
        }
        Err(e) => {
            // The mix error is the one worth reporting; the next mix clears a leftover folder.
            let _ = fs::remove_dir_all(&work);
            Err(e)
        }
    }
}

/// Removes this mix's work folder once its parts are published. A failure here never fails the
/// finished mix; the folder comes back to the caller so it can log it.
fn remove_work_dir(work: &Path) -> Option<PathBuf> {
    fs::remove_dir(work).err().map(|_| work.to_path_buf())
}

/// Folders an earlier, interrupted mix left behind. Best effort: one that cannot be removed
/// stays, and the mix goes on.
fn clear_stale_work_dirs(out_dir: &Path) {
    let Ok(entries) = fs::read_dir(out_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let is_work_dir = entry.file_name().to_string_lossy().starts_with(WORK_DIR_PREFIX)
            && entry.file_type().is_ok_and(|t| t.is_dir());
        if is_work_dir {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// Mixes into `work`. The mic track is read leniently: a mic file that is missing or cut off ends
/// that track where it stops and the rest of it is silence, because a mic failure (or a crash
/// during one) must not cost the meeting audio. The meeting track is strict. When nothing at all
/// could be decoded the mic's own error is returned, so the failure names the file.
fn encode_mix(
    mic_parts: &[PathBuf],
    meeting_parts: &[PathBuf],
    work: &Path,
    base: &str,
    opts: EncoderOpts,
) -> Result<(Vec<PathBuf>, Option<String>), MixError> {
    let mut mic = TrackReader::lenient(mic_parts);
    let mut meeting = TrackReader::new(meeting_parts);
    let mut roller = PartRoller::new(work, base, TrackKind::Mic, opts);
    let mut mixed = Vec::with_capacity(BLOCK_SAMPLES);
    let mut total = 0usize;
    loop {
        mic.fill(BLOCK_SAMPLES)?;
        meeting.fill(BLOCK_SAMPLES)?;
        let n = mic.buf.len().max(meeting.buf.len()).min(BLOCK_SAMPLES);
        if n == 0 {
            break;
        }
        mixed.clear();
        mixed.extend((0..n).map(|i| {
            let a = mic.buf.get(i).copied().unwrap_or(0.0);
            let b = meeting.buf.get(i).copied().unwrap_or(0.0);
            limit((a + b) * MIX_GAIN)
        }));
        mic.consume(n);
        meeting.consume(n);
        roller.write(&mixed)?;
        total += n;
    }
    if total == 0 {
        if let Some(damage) = mic.damage.take() {
            return Err(damage);
        }
    }
    let mic_issue = mic.damage.as_ref().map(ToString::to_string);
    let staged = roller.finish()?.into_iter().map(|f| f.path).collect();
    Ok((staged, mic_issue))
}

/// Puts the staged parts under their final names. The completion marker goes first (an old set
/// stops counting as complete the moment its files start changing) and is written last, after every
/// rename succeeded, so a set without a valid marker is never reused.
fn publish(staged: &[PathBuf], out_dir: &Path, base: &str) -> Result<Vec<PathBuf>, MixError> {
    let marker = out_dir.join(naming::mixed_marker_file(base));
    match fs::remove_file(&marker) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(MixError::Io { path: marker, source: e }),
    }
    let finals: Vec<PathBuf> = (1u32..)
        .zip(staged)
        .map(|(part, _)| out_dir.join(naming::mixed_file(base, part)))
        .collect();
    let stale = (staged.len() as u32 + 1..)
        .map(|part| out_dir.join(naming::mixed_file(base, part)))
        .take_while(|p| p.exists());
    for old in stale {
        fs::remove_file(&old).map_err(|e| MixError::Io { path: old, source: e })?;
    }
    for (from, to) in staged.iter().zip(&finals).rev() {
        fs::rename(from, to).map_err(|e| MixError::Io { path: to.clone(), source: e })?;
    }
    write_marker(&marker, &finals)?;
    Ok(finals)
}

fn write_marker(marker: &Path, parts: &[PathBuf]) -> Result<(), MixError> {
    let io = |path: &Path, source| MixError::Io { path: path.to_path_buf(), source };
    let mut body = String::new();
    for part in parts {
        let bytes = fs::metadata(part).map_err(|e| io(part, e))?.len();
        let name = part.file_name().unwrap_or_default().to_string_lossy();
        body.push_str(&format!("{bytes}\t{name}\n"));
    }
    let temp = marker.with_extension("tmp");
    fs::write(&temp, body).map_err(|e| io(&temp, e))?;
    fs::rename(&temp, marker).map_err(|e| io(marker, e))
}

/// The parts of a finished mix in `out_dir`, in order, or `None` when there is no complete set:
/// no marker, an unreadable marker, or a listed part that is missing or has a different size.
/// A caller that wants to reuse a mix must go through this, never look for `<base> - recording.ogg`.
pub fn complete_parts(out_dir: &Path, base: &str) -> Option<Vec<PathBuf>> {
    let body = fs::read_to_string(out_dir.join(naming::mixed_marker_file(base))).ok()?;
    let mut parts = Vec::new();
    for line in body.lines() {
        let (bytes, name) = line.split_once('\t')?;
        let path = out_dir.join(name);
        if fs::metadata(&path).ok()?.len() != bytes.parse::<u64>().ok()? {
            return None;
        }
        parts.push(path);
    }
    let expected: Vec<PathBuf> = (1u32..)
        .zip(&parts)
        .map(|(part, _)| out_dir.join(naming::mixed_file(base, part)))
        .collect();
    (!parts.is_empty() && parts == expected).then_some(parts)
}

pub fn is_complete(out_dir: &Path, base: &str) -> bool {
    complete_parts(out_dir, base).is_some()
}

/// Soft peak limiter: untouched below the knee, then bent with `tanh` so the output can never
/// pass the ceiling however loud the sum is.
pub fn limit(x: f32) -> f32 {
    let magnitude = x.abs();
    if magnitude <= LIMIT_KNEE {
        return x;
    }
    let span = LIMIT_CEILING - LIMIT_KNEE;
    (LIMIT_KNEE + span * ((magnitude - LIMIT_KNEE) / span).tanh()).copysign(x)
}

/// An Ogg page header is 27 bytes; a file shorter than that holds no page.
const OGG_PAGE_HEADER_LEN: u64 = 27;

/// A read error from the Ogg layer. A file that ends in the middle of a page is `Truncated`; any
/// other error (a wrong checksum, junk where a page should be) is `Corrupt`.
fn read_error(path: &Path, e: ogg::reading::OggReadError) -> MixError {
    match e {
        ogg::reading::OggReadError::ReadError(io) if io.kind() == std::io::ErrorKind::UnexpectedEof => {
            MixError::Truncated { path: path.to_path_buf(), reason: "the file ends in the middle of a page".into() }
        }
        other => MixError::Corrupt { path: path.to_path_buf(), reason: other.to_string() },
    }
}

/// What a lenient track reader forgives: a part that is missing or cut off.
fn is_forgivable(e: &MixError) -> bool {
    match e {
        MixError::Truncated { .. } => true,
        MixError::Io { source, .. } => source.kind() == std::io::ErrorKind::NotFound,
        _ => false,
    }
}

/// One Opus-in-Ogg part, decoded packet by packet.
struct PartReader {
    path: PathBuf,
    packets: PacketReader<BufReader<File>>,
    decoder: Decoder,
    pre_skip: u64,
    /// Samples decoded so far, pre-skip included (granule positions count from the stream start).
    position: u64,
}

impl PartReader {
    fn open(path: &Path) -> Result<Self, MixError> {
        let file = File::open(path).map_err(|e| MixError::Io { path: path.to_path_buf(), source: e })?;
        let corrupt = |reason: String| MixError::Corrupt { path: path.to_path_buf(), reason };
        let cut = |reason: &str| MixError::Truncated { path: path.to_path_buf(), reason: reason.into() };
        let len = file.metadata().map_err(|e| MixError::Io { path: path.to_path_buf(), source: e })?.len();
        if len == 0 {
            return Err(cut("the file is empty"));
        }
        if len < OGG_PAGE_HEADER_LEN {
            // Short, and either the start of a page (cut off) or junk (corrupt, as before).
            let bytes = fs::read(path).map_err(|e| MixError::Io { path: path.to_path_buf(), source: e })?;
            if bytes.starts_with(b"OggS") || b"OggS".starts_with(&bytes) {
                return Err(cut("the file ends before its first page is complete"));
            }
        }
        let mut packets = PacketReader::new(BufReader::new(file));

        let head = packets
            .read_packet()
            .map_err(|e| read_error(path, e))?
            .ok_or_else(|| cut("the file holds no Ogg packets"))?;
        if head.data.len() < OPUS_HEAD_MIN_LEN || &head.data[..8] != b"OpusHead" {
            return Err(corrupt("the first packet is not an OpusHead".into()));
        }
        if head.data[9] != 1 {
            return Err(corrupt(format!("expected mono audio, found {} channels", head.data[9])));
        }
        let pre_skip = u64::from(u16::from_le_bytes([head.data[10], head.data[11]]));

        let tags = packets
            .read_packet()
            .map_err(|e| read_error(path, e))?
            .ok_or_else(|| cut("the file ends after OpusHead"))?;
        if !tags.data.starts_with(b"OpusTags") {
            return Err(corrupt("the second packet is not an OpusTags".into()));
        }

        let decoder = Decoder::new(SAMPLE_RATE, Channels::Mono).map_err(|e| corrupt(e.to_string()))?;
        Ok(Self { path: path.to_path_buf(), packets, decoder, pre_skip, position: 0 })
    }

    /// Decodes the next packet and appends its kept samples to `out`. `false` at end of file.
    /// Pre-skip is dropped from the front; the end-of-stream granule trims the padded last frame.
    fn next_into(&mut self, out: &mut Vec<f32>) -> Result<bool, MixError> {
        let corrupt = |path: &Path, reason: String| MixError::Corrupt { path: path.to_path_buf(), reason };
        let Some(packet) = self.packets.read_packet().map_err(|e| read_error(&self.path, e))? else {
            return Ok(false);
        };
        let mut frame = [0.0f32; MAX_FRAME_SAMPLES];
        let decoded = self
            .decoder
            .decode_float(&packet.data, &mut frame, false)
            .map_err(|e| corrupt(&self.path, e.to_string()))?;
        let start = self.position;
        let end = start + decoded as u64;
        self.position = end;

        let claimed_end = packet.last_in_stream().then(|| packet.absgp_page());
        let from = start.max(self.pre_skip);
        let to = claimed_end.map_or(end, |granule| granule.min(end));
        if to > from {
            out.extend_from_slice(&frame[(from - start) as usize..(to - start) as usize]);
        }
        if let Some(granule) = claimed_end.filter(|g| *g > end) {
            // The encoder never flushes its look-ahead, so a part's last packet can end a few
            // milliseconds short of the length its granule position claims. Silence fills the gap,
            // so every part keeps its stated length and the two tracks stay on one timeline.
            let shortfall = granule - end;
            if shortfall > MAX_FRAME_SAMPLES as u64 {
                return Err(corrupt(
                    &self.path,
                    format!("the end granule position {granule} is {shortfall} samples past the decoded audio"),
                ));
            }
            out.resize(out.len() + shortfall as usize, 0.0);
        }
        Ok(true)
    }
}

/// One track made of ordered parts, decoded on demand into `buf`.
struct TrackReader {
    pending: std::vec::IntoIter<PathBuf>,
    current: Option<PartReader>,
    buf: Vec<f32>,
    /// A lenient reader ends the track at a missing or cut-off part instead of failing.
    lenient: bool,
    /// Why a lenient reader ended its track early.
    damage: Option<MixError>,
}

impl TrackReader {
    fn new(paths: &[PathBuf]) -> Self {
        Self { pending: paths.to_vec().into_iter(), current: None, buf: Vec::new(), lenient: false, damage: None }
    }

    /// Like [`TrackReader::new`], but a missing or cut-off part ends the track there. The samples
    /// decoded before it are kept; the rest of the track is whatever the caller pads it with.
    fn lenient(paths: &[PathBuf]) -> Self {
        Self { lenient: true, ..Self::new(paths) }
    }

    /// Decodes until `buf` holds at least `want` samples or the track ends.
    fn fill(&mut self, want: usize) -> Result<(), MixError> {
        match self.fill_parts(want) {
            Err(e) if self.lenient && is_forgivable(&e) => {
                self.damage = Some(e);
                self.current = None;
                self.pending = Vec::new().into_iter();
                Ok(())
            }
            other => other,
        }
    }

    fn fill_parts(&mut self, want: usize) -> Result<(), MixError> {
        while self.buf.len() < want {
            if self.current.is_none() {
                let Some(path) = self.pending.next() else {
                    return Ok(());
                };
                self.current = Some(PartReader::open(&path)?);
            }
            let part = self.current.as_mut().expect("opened above");
            if !part.next_into(&mut self.buf)? {
                self.current = None;
            }
        }
        Ok(())
    }

    fn consume(&mut self, n: usize) {
        self.buf.drain(..n.min(self.buf.len()));
    }
}

/// Streams the samples of one track's ordered parts (mono, [`SAMPLE_RATE`]) in blocks, with the
/// same decode path the mixer uses: pre-skip dropped, a part's last packet padded to its stated
/// length. Memory stays at one block however long the recording is.
pub struct PartsDecoder {
    track: TrackReader,
}

impl PartsDecoder {
    pub fn new(parts: &[PathBuf]) -> Self {
        Self { track: TrackReader::new(parts) }
    }

    /// The next `max` samples, fewer at the end of the track, and an empty block once it is done.
    pub fn next_block(&mut self, max: usize) -> Result<Vec<f32>, MixError> {
        self.track.fill(max)?;
        let n = max.min(self.track.buf.len());
        let block = self.track.buf[..n].to_vec();
        self.track.consume(n);
        Ok(block)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoder::PartRoller;
    use crate::naming::TrackKind;

    const RATE: usize = 48_000;

    fn mix_tracks(
        mic: &[PathBuf],
        meeting: &[PathBuf],
        out: &Path,
        base: &str,
    ) -> Result<Vec<PathBuf>, MixError> {
        super::mix_tracks(mic, meeting, out, base).map(|o| o.parts)
    }

    fn mix_tracks_with_opts(
        mic: &[PathBuf],
        meeting: &[PathBuf],
        out: &Path,
        base: &str,
        opts: EncoderOpts,
    ) -> Result<Vec<PathBuf>, MixError> {
        super::mix_tracks_with_opts(mic, meeting, out, base, opts).map(|o| o.parts)
    }

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rc-mix-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn tone(hz: f32, amplitude: f32, samples: usize) -> Vec<f32> {
        (0..samples)
            .map(|i| amplitude * (2.0 * std::f32::consts::PI * hz * i as f32 / RATE as f32).sin())
            .collect()
    }

    fn write_track(
        dir: &Path,
        kind: TrackKind,
        samples: &[f32],
        opts: EncoderOpts,
    ) -> Vec<PathBuf> {
        let mut roller = PartRoller::new(dir, "in", kind, opts);
        for chunk in samples.chunks(7_000) {
            roller.write(chunk).unwrap();
        }
        roller.finish().unwrap().into_iter().map(|f| f.path).collect()
    }

    fn decode(paths: &[PathBuf]) -> Vec<f32> {
        let mut reader = TrackReader::new(paths);
        reader.fill(usize::MAX).unwrap();
        reader.buf
    }

    /// Amplitude of one frequency in `x` (Goertzel).
    fn amplitude_at(x: &[f32], hz: f64) -> f64 {
        let w = 2.0 * std::f64::consts::PI * hz / RATE as f64;
        let coeff = 2.0 * w.cos();
        let (mut s1, mut s2) = (0.0f64, 0.0f64);
        for &v in x {
            let s = f64::from(v) + coeff * s1 - s2;
            s2 = s1;
            s1 = s;
        }
        2.0 * (s1 * s1 + s2 * s2 - coeff * s1 * s2).max(0.0).sqrt() / x.len() as f64
    }

    fn dirs() -> (PathBuf, PathBuf, PathBuf) {
        let root = temp_dir();
        let input = root.join("in");
        let out = root.join("out");
        std::fs::create_dir_all(&input).unwrap();
        (root, input, out)
    }

    const PRESENT: f64 = 0.12;
    const ABSENT: f64 = 0.02;

    #[test]
    fn parts_decoder_streams_the_same_samples_as_a_whole_decode() {
        let (root, input, _out) = dirs();
        let opts = EncoderOpts { part_cap_bytes: 4096, ..EncoderOpts::default() };
        let parts = write_track(&input, TrackKind::Mic, &tone(440.0, 0.3, 3 * RATE), opts);
        assert!(parts.len() > 1, "the cap must split the track");
        let whole = decode(&parts);

        let mut streamed = Vec::new();
        let mut decoder = PartsDecoder::new(&parts);
        loop {
            let block = decoder.next_block(7_777).unwrap();
            if block.is_empty() {
                break;
            }
            assert!(block.len() <= 7_777);
            streamed.extend(block);
        }
        assert_eq!(streamed, whole);
        assert!(decoder.next_block(10).unwrap().is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn both_tones_are_present_and_length_is_the_longer_track() {
        let (root, input, out) = dirs();
        let mic = write_track(&input, TrackKind::Mic, &tone(440.0, 0.3, 3 * RATE), EncoderOpts::default());
        let meeting = write_track(&input, TrackKind::Meeting, &tone(1000.0, 0.3, 2 * RATE), EncoderOpts::default());

        let parts = mix_tracks(&mic, &meeting, &out, "rec").unwrap();
        assert_eq!(parts, vec![out.join("rec - recording.ogg")]);

        let pcm = decode(&parts);
        assert_eq!(pcm.len(), 3 * RATE);
        let overlap = &pcm[RATE / 2..RATE * 3 / 2];
        assert!(amplitude_at(overlap, 440.0) > PRESENT, "mic tone missing");
        assert!(amplitude_at(overlap, 1000.0) > PRESENT, "meeting tone missing");
        let tail = &pcm[2 * RATE + 4_800..];
        assert!(amplitude_at(tail, 440.0) > PRESENT);
        assert!(amplitude_at(tail, 1000.0) < ABSENT, "shorter track must be padded with silence");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn loud_sources_never_reach_full_scale() {
        let (root, input, out) = dirs();
        let mic = write_track(&input, TrackKind::Mic, &tone(440.0, 0.9, 2 * RATE), EncoderOpts::default());
        let meeting = write_track(&input, TrackKind::Meeting, &tone(440.0, 0.9, 2 * RATE), EncoderOpts::default());

        let pcm = decode(&mix_tracks(&mic, &meeting, &out, "rec").unwrap());
        let peak = pcm.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak < 0.95, "peak {peak}");
        let rms = (pcm.iter().map(|s| s * s).sum::<f32>() / pcm.len() as f32).sqrt();
        assert!(rms > 0.3, "mix collapsed, rms {rms}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn mic_only_is_kept_and_audible() {
        let (root, input, out) = dirs();
        let mic = write_track(&input, TrackKind::Mic, &tone(440.0, 0.3, 2 * RATE), EncoderOpts::default());
        let pcm = decode(&mix_tracks(&mic, &[], &out, "rec").unwrap());
        assert_eq!(pcm.len(), 2 * RATE);
        assert!(amplitude_at(&pcm[RATE / 2..RATE * 3 / 2], 440.0) > PRESENT);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn meeting_only_is_kept_and_audible() {
        let (root, input, out) = dirs();
        let meeting = write_track(&input, TrackKind::Meeting, &tone(1000.0, 0.3, 2 * RATE), EncoderOpts::default());
        let pcm = decode(&mix_tracks(&[], &meeting, &out, "rec").unwrap());
        assert_eq!(pcm.len(), 2 * RATE);
        assert!(amplitude_at(&pcm[RATE / 2..RATE * 3 / 2], 1000.0) > PRESENT);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn meeting_that_starts_with_silence_stays_aligned() {
        let (root, input, out) = dirs();
        let mic = write_track(&input, TrackKind::Mic, &tone(440.0, 0.3, 3 * RATE), EncoderOpts::default());
        let mut late = vec![0.0f32; RATE];
        late.extend(tone(1000.0, 0.3, 2 * RATE));
        let meeting = write_track(&input, TrackKind::Meeting, &late, EncoderOpts::default());

        let pcm = decode(&mix_tracks(&mic, &meeting, &out, "rec").unwrap());
        assert_eq!(pcm.len(), 3 * RATE);
        assert!(amplitude_at(&pcm[4_800..RATE - 4_800], 1000.0) < ABSENT);
        assert!(amplitude_at(&pcm[RATE + 12_000..RATE + 60_000], 1000.0) > PRESENT);
        assert!(amplitude_at(&pcm[RATE + 12_000..RATE + 60_000], 440.0) > PRESENT);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn multi_part_inputs_are_joined_in_order() {
        let (root, input, out) = dirs();
        let small = EncoderOpts { part_cap_bytes: 4096, ..EncoderOpts::default() };
        let mic = write_track(&input, TrackKind::Mic, &tone(440.0, 0.3, 3 * RATE), small);
        assert!(mic.len() >= 2, "{} mic parts", mic.len());
        let meeting = write_track(&input, TrackKind::Meeting, &tone(1000.0, 0.3, 3 * RATE), small);
        assert!(meeting.len() >= 2);

        let pcm = decode(&mix_tracks(&mic, &meeting, &out, "rec").unwrap());
        assert_eq!(pcm.len(), 3 * RATE);
        for (from, to) in [(4_800, RATE), (RATE + 4_800, 2 * RATE), (2 * RATE + 4_800, 3 * RATE - 4_800)] {
            assert!(amplitude_at(&pcm[from..to], 440.0) > PRESENT, "440 missing in {from}..{to}");
            assert!(amplitude_at(&pcm[from..to], 1000.0) > PRESENT, "1000 missing in {from}..{to}");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn output_over_the_part_cap_rolls_to_numbered_parts() {
        let (root, input, out) = dirs();
        let mic = write_track(&input, TrackKind::Mic, &tone(440.0, 0.3, 3 * RATE), EncoderOpts::default());
        let meeting = write_track(&input, TrackKind::Meeting, &tone(1000.0, 0.3, 3 * RATE), EncoderOpts::default());
        let small = EncoderOpts { part_cap_bytes: 4096, ..EncoderOpts::default() };

        let parts = mix_tracks_with_opts(&mic, &meeting, &out, "rec", small).unwrap();
        assert!(parts.len() >= 2, "{} parts", parts.len());
        assert_eq!(parts[0], out.join("rec - recording.ogg"));
        assert_eq!(parts[1], out.join("rec - recording part 2.ogg"));
        assert!(parts.iter().all(|p| p.exists()));
        assert_eq!(decode(&parts).len(), 3 * RATE);

        let mut names: Vec<_> = std::fs::read_dir(&out)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names.len(), parts.len() + 1, "only the parts and the marker: {names:?}");
        assert!(names.contains(&naming::mixed_marker_file("rec")), "{names:?}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_shorter_remix_removes_stale_higher_parts() {
        let (root, input, out) = dirs();
        let mic = write_track(&input, TrackKind::Mic, &tone(440.0, 0.3, 3 * RATE), EncoderOpts::default());
        let small = EncoderOpts { part_cap_bytes: 4096, ..EncoderOpts::default() };
        let first = mix_tracks_with_opts(&mic, &[], &out, "rec", small).unwrap();
        assert!(first.len() >= 2);

        let second = mix_tracks(&mic, &[], &out, "rec").unwrap();
        assert_eq!(second.len(), 1);
        assert!(!out.join("rec - recording part 2.ogg").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_finished_mix_is_complete_and_lists_its_parts() {
        let (root, input, out) = dirs();
        let mic = write_track(&input, TrackKind::Mic, &tone(440.0, 0.3, 3 * RATE), EncoderOpts::default());
        assert!(complete_parts(&out, "rec").is_none(), "nothing mixed yet");
        let small = EncoderOpts { part_cap_bytes: 4096, ..EncoderOpts::default() };
        let parts = mix_tracks_with_opts(&mic, &[], &out, "rec", small).unwrap();
        assert!(parts.len() >= 2);
        assert_eq!(complete_parts(&out, "rec"), Some(parts));
        assert!(is_complete(&out, "rec"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_set_missing_a_part_or_changed_in_size_is_incomplete() {
        let (root, input, out) = dirs();
        let mic = write_track(&input, TrackKind::Mic, &tone(440.0, 0.3, 3 * RATE), EncoderOpts::default());
        let small = EncoderOpts { part_cap_bytes: 4096, ..EncoderOpts::default() };
        let parts = mix_tracks_with_opts(&mic, &[], &out, "rec", small).unwrap();

        let last = parts.last().unwrap();
        let bytes = std::fs::read(last).unwrap();
        std::fs::write(last, &bytes[..bytes.len() - 1]).unwrap();
        assert!(!is_complete(&out, "rec"), "a part with a different size");

        std::fs::write(last, &bytes).unwrap();
        assert!(is_complete(&out, "rec"));
        std::fs::remove_file(last).unwrap();
        assert!(!is_complete(&out, "rec"), "a missing part");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_failed_publish_leaves_the_set_incomplete_and_a_remix_repairs_it() {
        let (root, input, out) = dirs();
        let mic = write_track(&input, TrackKind::Mic, &tone(440.0, 0.3, 3 * RATE), EncoderOpts::default());
        let small = EncoderOpts { part_cap_bytes: 4096, ..EncoderOpts::default() };
        let first = mix_tracks_with_opts(&mic, &[], &out, "rec", small).unwrap();
        assert!(first.len() >= 2 && is_complete(&out, "rec"));

        // A non-empty folder where part 2 belongs makes the rename of part 2 fail.
        std::fs::remove_file(&first[1]).unwrap();
        std::fs::create_dir_all(first[1].join("blocker")).unwrap();
        assert!(mix_tracks_with_opts(&mic, &[], &out, "rec", small).is_err());
        assert!(!is_complete(&out, "rec"), "a half-published set must not count as complete");

        std::fs::remove_dir_all(&first[1]).unwrap();
        let again = mix_tracks_with_opts(&mic, &[], &out, "rec", small).unwrap();
        assert_eq!(complete_parts(&out, "rec"), Some(again));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_clean_mix_reports_no_leftover_work_folder() {
        let (root, input, out) = dirs();
        let mic = write_track(&input, TrackKind::Mic, &tone(440.0, 0.3, RATE), EncoderOpts::default());
        let outcome = super::mix_tracks(&mic, &[], &out, "rec").unwrap();
        assert_eq!(outcome.leftover_work_dir, None);
        assert_eq!(outcome.parts, vec![out.join("rec - recording.ogg")]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_work_folder_that_cannot_be_removed_is_returned_not_raised() {
        let root = temp_dir();
        let stuck = root.join(".mix-stuck");
        std::fs::create_dir_all(&stuck).unwrap();
        std::fs::write(stuck.join("dropped-by-someone"), b"x").unwrap();
        assert_eq!(remove_work_dir(&stuck), Some(stuck.clone()));

        let empty = root.join(".mix-empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert_eq!(remove_work_dir(&empty), None);
        assert!(!empty.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_next_mix_clears_a_stale_work_folder() {
        let (root, input, out) = dirs();
        let stale = out.join(".mix-left-by-a-crash");
        std::fs::create_dir_all(&stale).unwrap();
        std::fs::write(stale.join("half.ogg"), b"half").unwrap();
        let keep = out.join("rec - recording.json");
        std::fs::write(&keep, b"{}").unwrap();

        let mic = write_track(&input, TrackKind::Mic, &tone(440.0, 0.3, RATE), EncoderOpts::default());
        super::mix_tracks(&mic, &[], &out, "rec").unwrap();
        assert!(!stale.exists());
        assert!(keep.exists(), "only work folders are cleared");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn no_input_is_an_error() {
        let (root, _input, out) = dirs();
        assert!(matches!(mix_tracks(&[], &[], &out, "rec"), Err(MixError::NoInput)));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_corrupt_part_fails_naming_the_file_and_leaves_nothing_behind() {
        let (root, input, out) = dirs();
        let good = write_track(&input, TrackKind::Mic, &tone(440.0, 0.3, RATE), EncoderOpts::default());
        let bad = input.join("junk - meeting.ogg");
        std::fs::write(&bad, b"this is not audio at all").unwrap();

        let err = mix_tracks(&good, std::slice::from_ref(&bad), &out, "rec").unwrap_err();
        assert!(matches!(&err, MixError::Corrupt { path, .. } if path == &bad), "{err}");
        assert!(err.to_string().contains("junk - meeting.ogg"));
        let left: Vec<_> = std::fs::read_dir(&out).unwrap().collect();
        assert!(left.is_empty(), "{} entries left in the output folder", left.len());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_missing_part_fails_naming_the_file() {
        let (root, input, out) = dirs();
        let gone = input.join("gone - mic.ogg");
        let err = mix_tracks(std::slice::from_ref(&gone), &[], &out, "rec").unwrap_err();
        assert!(matches!(&err, MixError::Io { path, .. } if path == &gone), "{err}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_flipped_byte_in_a_part_is_reported_not_skipped() {
        let (root, input, out) = dirs();
        let mic = write_track(&input, TrackKind::Mic, &tone(440.0, 0.3, 2 * RATE), EncoderOpts::default());
        let mut bytes = std::fs::read(&mic[0]).unwrap();
        let mid = bytes.len() / 2;
        bytes[mid] ^= 0xFF;
        std::fs::write(&mic[0], bytes).unwrap();

        let err = mix_tracks(&mic, &[], &out, "rec").unwrap_err();
        assert!(matches!(&err, MixError::Corrupt { path, .. } if path == &mic[0]), "{err}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Cuts `path` inside the page that starts last before byte `around`: what a crash or a
    /// killed writer leaves.
    fn cut_inside_a_page(path: &Path, around: usize) {
        let bytes = std::fs::read(path).unwrap();
        let page = bytes[..around].windows(4).rposition(|w| w == b"OggS").expect("a page before the cut");
        std::fs::write(path, &bytes[..(page + 40).min(bytes.len() - 1)]).unwrap();
    }

    fn mic_and_meeting(seconds: usize) -> (PathBuf, PathBuf, PathBuf, Vec<PathBuf>, Vec<PathBuf>) {
        let (root, input, out) = dirs();
        let mic = write_track(&input, TrackKind::Mic, &tone(440.0, 0.3, seconds * RATE), EncoderOpts::default());
        let meeting = write_track(&input, TrackKind::Meeting, &tone(1000.0, 0.3, seconds * RATE), EncoderOpts::default());
        (root, input, out, mic, meeting)
    }

    #[test]
    fn a_mic_cut_off_inside_a_page_is_silence_for_the_rest() {
        let (root, _input, out, mic, meeting) = mic_and_meeting(3);
        let size = std::fs::metadata(&mic[0]).unwrap().len() as usize;
        cut_inside_a_page(&mic[0], size * 3 / 5);

        let outcome = super::mix_tracks(&mic, &meeting, &out, "rec").unwrap();
        let pcm = decode(&outcome.parts);
        assert_eq!(pcm.len(), 3 * RATE, "the mix keeps the meeting's length");
        assert!(amplitude_at(&pcm[..RATE / 3], 440.0) > PRESENT, "the mic before the cut is kept");
        assert!(amplitude_at(&pcm[2 * RATE..], 440.0) < ABSENT, "the mic after the cut is silence");
        assert!(amplitude_at(&pcm[2 * RATE..], 1000.0) > PRESENT, "the meeting plays to the end");
        let issue = outcome.mic_issue.expect("the cut is reported, not skipped");
        assert!(issue.contains("in - mic.ogg"), "{issue}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_mic_cut_off_inside_its_first_page_is_silence() {
        let (root, _input, out, mic, meeting) = mic_and_meeting(2);
        let bytes = std::fs::read(&mic[0]).unwrap();
        std::fs::write(&mic[0], &bytes[..30]).unwrap();

        let outcome = super::mix_tracks(&mic, &meeting, &out, "rec").unwrap();
        let pcm = decode(&outcome.parts);
        assert_eq!(pcm.len(), 2 * RATE);
        assert!(amplitude_at(&pcm, 440.0) < ABSENT);
        assert!(amplitude_at(&pcm, 1000.0) > PRESENT);
        assert!(outcome.mic_issue.is_some());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_mic_file_with_no_bytes_is_silence() {
        let (root, input, out) = dirs();
        let meeting = write_track(&input, TrackKind::Meeting, &tone(1000.0, 0.3, 2 * RATE), EncoderOpts::default());
        let empty = input.join("in - mic.ogg");
        std::fs::write(&empty, b"").unwrap();

        let outcome = super::mix_tracks(std::slice::from_ref(&empty), &meeting, &out, "rec").unwrap();
        let pcm = decode(&outcome.parts);
        assert_eq!(pcm.len(), 2 * RATE);
        assert!(amplitude_at(&pcm, 1000.0) > PRESENT);
        assert!(outcome.mic_issue.expect("reported").contains("empty"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_missing_mic_file_is_silence() {
        let (root, input, out) = dirs();
        let meeting = write_track(&input, TrackKind::Meeting, &tone(1000.0, 0.3, 2 * RATE), EncoderOpts::default());
        let gone = input.join("gone - mic.ogg");

        let outcome = super::mix_tracks(std::slice::from_ref(&gone), &meeting, &out, "rec").unwrap();
        assert_eq!(decode(&outcome.parts).len(), 2 * RATE);
        assert!(outcome.mic_issue.expect("reported").contains("gone - mic.ogg"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_recording_with_no_mic_parts_mixes_the_meeting_alone_and_reports_nothing() {
        let (root, input, out) = dirs();
        let meeting = write_track(&input, TrackKind::Meeting, &tone(1000.0, 0.3, 2 * RATE), EncoderOpts::default());
        let outcome = super::mix_tracks(&[], &meeting, &out, "rec").unwrap();
        assert_eq!(decode(&outcome.parts).len(), 2 * RATE);
        assert_eq!(outcome.mic_issue, None, "no mic track is not a damaged one");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_mic_shorter_than_the_meeting_is_padded_with_silence_and_is_not_an_issue() {
        let (root, input, out) = dirs();
        let mic = write_track(&input, TrackKind::Mic, &tone(440.0, 0.3, RATE), EncoderOpts::default());
        let meeting = write_track(&input, TrackKind::Meeting, &tone(1000.0, 0.3, 3 * RATE), EncoderOpts::default());

        let outcome = super::mix_tracks(&mic, &meeting, &out, "rec").unwrap();
        let pcm = decode(&outcome.parts);
        assert_eq!(pcm.len(), 3 * RATE, "the mixed length is the longer track");
        assert!(amplitude_at(&pcm[..RATE / 2], 440.0) > PRESENT);
        assert!(amplitude_at(&pcm[2 * RATE..], 440.0) < ABSENT);
        assert_eq!(outcome.mic_issue, None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_mic_that_is_silent_from_a_failure_to_the_end_mixes_like_any_other() {
        let (root, input, out) = dirs();
        let mut samples = tone(440.0, 0.3, RATE);
        samples.resize(4 * RATE, 0.0);
        let mic = write_track(&input, TrackKind::Mic, &samples, EncoderOpts::default());
        let meeting = write_track(&input, TrackKind::Meeting, &tone(1000.0, 0.3, 4 * RATE), EncoderOpts::default());

        let outcome = super::mix_tracks(&mic, &meeting, &out, "rec").unwrap();
        let pcm = decode(&outcome.parts);
        assert_eq!(pcm.len(), 4 * RATE);
        assert!(amplitude_at(&pcm[2 * RATE..], 1000.0) > PRESENT);
        assert_eq!(outcome.mic_issue, None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_cut_last_mic_part_keeps_the_parts_before_it() {
        let (root, input, out) = dirs();
        let opts = EncoderOpts { part_cap_bytes: 4096, ..EncoderOpts::default() };
        let mic = write_track(&input, TrackKind::Mic, &tone(440.0, 0.3, 3 * RATE), opts);
        assert!(mic.len() > 2, "the cap must split the track");
        let meeting = write_track(&input, TrackKind::Meeting, &tone(1000.0, 0.3, 3 * RATE), EncoderOpts::default());
        let last = mic.last().unwrap();
        let size = std::fs::metadata(last).unwrap().len() as usize;
        cut_inside_a_page(last, size * 3 / 5);

        let outcome = super::mix_tracks(&mic, &meeting, &out, "rec").unwrap();
        let pcm = decode(&outcome.parts);
        assert_eq!(pcm.len(), 3 * RATE);
        assert!(amplitude_at(&pcm[..RATE / 2], 440.0) > PRESENT, "the whole parts before the cut play");
        assert!(outcome.mic_issue.is_some());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn nothing_decodable_is_still_an_error_naming_the_mic_file() {
        let (root, input, out) = dirs();
        let empty = input.join("in - mic.ogg");
        std::fs::write(&empty, b"").unwrap();
        let err = mix_tracks(std::slice::from_ref(&empty), &[], &out, "rec").unwrap_err();
        assert!(err.to_string().contains("in - mic.ogg"), "{err}");

        let both_empty = input.join("in - meeting.ogg");
        std::fs::write(&both_empty, b"").unwrap();
        assert!(mix_tracks(std::slice::from_ref(&empty), std::slice::from_ref(&both_empty), &out, "rec").is_err());
        let left: Vec<_> = std::fs::read_dir(&out).unwrap().collect();
        assert!(left.is_empty(), "a failed mix leaves nothing behind");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_damaged_meeting_track_is_still_an_error_even_with_a_good_mic() {
        let (root, _input, out, mic, meeting) = mic_and_meeting(3);
        let size = std::fs::metadata(&meeting[0]).unwrap().len() as usize;
        cut_inside_a_page(&meeting[0], size * 3 / 5);
        let err = mix_tracks(&mic, &meeting, &out, "rec").unwrap_err();
        assert!(err.to_string().contains("in - meeting.ogg"), "{err}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_flipped_byte_in_the_mic_is_still_an_error_even_with_a_meeting_track() {
        let (root, _input, out, mic, meeting) = mic_and_meeting(2);
        let mut bytes = std::fs::read(&mic[0]).unwrap();
        let mid = bytes.len() / 2;
        bytes[mid] ^= 0xFF;
        std::fs::write(&mic[0], bytes).unwrap();
        let err = mix_tracks(&mic, &meeting, &out, "rec").unwrap_err();
        assert!(matches!(&err, MixError::Corrupt { path, .. } if path == &mic[0]), "{err}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn limiter_is_transparent_below_the_knee_and_bounded_above() {
        assert_eq!(limit(0.2), 0.2);
        assert_eq!(limit(-0.4), -0.4);
        assert!(limit(1.27) < LIMIT_CEILING);
        assert!(limit(100.0) <= LIMIT_CEILING);
        assert_eq!(limit(-3.0), -limit(3.0));
        assert!(limit(0.9) > limit(0.7), "must stay monotonic");
    }
}
