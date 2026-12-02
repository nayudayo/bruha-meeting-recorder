use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use ogg::writing::{PacketWriteEndInfo, PacketWriter};
use opus::{Application, Bitrate, Channels, Encoder};

use crate::naming::{self, TrackKind};
use crate::{Error, Result};

const SAMPLE_RATE: u32 = 48_000;
const FRAME_MS: u32 = 20;
const FRAME_SAMPLES: usize = (SAMPLE_RATE / 1000 * FRAME_MS) as usize;
const MAX_PACKET_BYTES: usize = 4000;
const VENDOR: &str = "bruha-recorder";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncoderOpts {
    pub sample_rate: u32,
    pub bitrate: i32,
    pub flush_ms: u32,
    pub part_cap_bytes: u64,
}

impl Default for EncoderOpts {
    fn default() -> Self {
        Self {
            sample_rate: SAMPLE_RATE,
            bitrate: 32_000,
            flush_ms: 1000,
            part_cap_bytes: 41_943_040,
        }
    }
}

impl EncoderOpts {
    fn validate(&self) -> Result<()> {
        if self.sample_rate != SAMPLE_RATE {
            return Err(Error::InvalidOptions(format!(
                "sample_rate must be {SAMPLE_RATE}, got {}",
                self.sample_rate
            )));
        }
        if self.flush_ms < FRAME_MS {
            return Err(Error::InvalidOptions(format!(
                "flush_ms must be at least {FRAME_MS}, got {}",
                self.flush_ms
            )));
        }
        if self.bitrate <= 0 {
            return Err(Error::InvalidOptions(format!(
                "bitrate must be positive, got {}",
                self.bitrate
            )));
        }
        if self.part_cap_bytes == 0 {
            return Err(Error::InvalidOptions(
                "part_cap_bytes must be positive".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinishedFile {
    pub path: PathBuf,
    pub bytes: u64,
    pub duration_ms: u64,
}

struct CountingFile {
    file: File,
    bytes: u64,
}

impl Write for CountingFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.file.write(buf)?;
        self.bytes += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Mono 48 kHz Opus in Ogg (RFC 7845). A page is closed about every `flush_ms`, so a file cut
/// mid-write still decodes up to its last complete page.
pub struct OggOpusWriter {
    path: PathBuf,
    ogg: PacketWriter<'static, CountingFile>,
    encoder: Encoder,
    serial: u32,
    pre_skip: u64,
    packets_per_page: u64,
    pending: Vec<f32>,
    held: Option<Vec<u8>>,
    packets_written: u64,
    samples_total: u64,
}

impl OggOpusWriter {
    pub fn create(path: &Path, opts: EncoderOpts) -> Result<Self> {
        opts.validate()?;
        let mut encoder = Encoder::new(opts.sample_rate, Channels::Mono, Application::Audio)?;
        encoder.set_bitrate(Bitrate::Bits(opts.bitrate))?;
        let pre_skip = u16::try_from(encoder.get_lookahead()?.max(0)).unwrap_or(u16::MAX);

        let file = File::create(path).map_err(|e| Error::io(path, e))?;
        let mut ogg = PacketWriter::new(CountingFile { file, bytes: 0 });
        let serial = uuid::Uuid::new_v4().as_u128() as u32;

        let mut head = Vec::with_capacity(19);
        head.extend_from_slice(b"OpusHead");
        head.push(1);
        head.push(1);
        head.extend_from_slice(&pre_skip.to_le_bytes());
        head.extend_from_slice(&opts.sample_rate.to_le_bytes());
        head.extend_from_slice(&0i16.to_le_bytes());
        head.push(0);

        let mut tags = Vec::new();
        tags.extend_from_slice(b"OpusTags");
        tags.extend_from_slice(&(VENDOR.len() as u32).to_le_bytes());
        tags.extend_from_slice(VENDOR.as_bytes());
        tags.extend_from_slice(&0u32.to_le_bytes());

        ogg.write_packet(head, serial, PacketWriteEndInfo::EndPage, 0)
            .map_err(|e| Error::io(path, e))?;
        ogg.write_packet(tags, serial, PacketWriteEndInfo::EndPage, 0)
            .map_err(|e| Error::io(path, e))?;

        Ok(Self {
            path: path.to_path_buf(),
            ogg,
            encoder,
            serial,
            pre_skip: u64::from(pre_skip),
            packets_per_page: u64::from(opts.flush_ms / FRAME_MS),
            pending: Vec::with_capacity(FRAME_SAMPLES),
            held: None,
            packets_written: 0,
            samples_total: 0,
        })
    }

    pub fn write(&mut self, samples: &[f32]) -> Result<()> {
        self.samples_total += samples.len() as u64;
        self.pending.extend_from_slice(samples);
        while self.pending.len() >= FRAME_SAMPLES {
            self.encode_pending_frame()?;
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<FinishedFile> {
        if !self.pending.is_empty() {
            self.pending.resize(FRAME_SAMPLES, 0.0);
            self.encode_pending_frame()?;
        }
        if self.held.is_none() {
            self.pending.resize(FRAME_SAMPLES, 0.0);
            self.encode_pending_frame()?;
        }
        let last = self
            .held
            .take()
            .expect("a packet is always held after the steps above");
        let granule = self.samples_total + self.pre_skip;
        self.ogg
            .write_packet(last, self.serial, PacketWriteEndInfo::EndStream, granule)
            .map_err(|e| Error::io(&self.path, e))?;
        let sink = self.ogg.inner_mut();
        sink.file
            .sync_all()
            .map_err(|e| Error::io(&self.path, e))?;
        Ok(FinishedFile {
            bytes: sink.bytes,
            duration_ms: self.samples_total * 1000 / u64::from(SAMPLE_RATE),
            path: self.path,
        })
    }

    pub fn bytes_written(&self) -> u64 {
        self.ogg.inner().bytes
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    fn encode_pending_frame(&mut self) -> Result<()> {
        let mut packet = vec![0u8; MAX_PACKET_BYTES];
        let n = self
            .encoder
            .encode_float(&self.pending[..FRAME_SAMPLES], &mut packet)?;
        packet.truncate(n);
        self.pending.drain(..FRAME_SAMPLES);
        self.push_packet(packet)
    }

    /// Packets are written one behind, so `finish` can mark the real last packet end-of-stream.
    fn push_packet(&mut self, packet: Vec<u8>) -> Result<()> {
        let Some(previous) = self.held.replace(packet) else {
            return Ok(());
        };
        self.packets_written += 1;
        let granule = self.packets_written * FRAME_SAMPLES as u64 + self.pre_skip;
        let end = if self.packets_written % self.packets_per_page == 0 {
            PacketWriteEndInfo::EndPage
        } else {
            PacketWriteEndInfo::NormalPacket
        };
        self.ogg
            .write_packet(previous, self.serial, end, granule)
            .map_err(|e| Error::io(&self.path, e))
    }
}

/// Writes one track as `<base> - <kind>.ogg`, starting `<base> - <kind> part N.ogg` once a part
/// reaches `part_cap_bytes`. A part is only closed on a frame boundary, so parts join gaplessly.
pub struct PartRoller {
    dir: PathBuf,
    base: String,
    kind: TrackKind,
    opts: EncoderOpts,
    next_part: u32,
    current: Option<OggOpusWriter>,
    finished: Vec<FinishedFile>,
}

impl PartRoller {
    pub fn new(dir: &Path, base: &str, kind: TrackKind, opts: EncoderOpts) -> Self {
        Self {
            dir: dir.to_path_buf(),
            base: base.to_string(),
            kind,
            opts,
            next_part: 1,
            current: None,
            finished: Vec::new(),
        }
    }

    pub fn write(&mut self, samples: &[f32]) -> Result<()> {
        let mut rest = samples;
        while !rest.is_empty() {
            if self.current.is_none() {
                self.current = Some(self.open_part()?);
            }
            let writer = self.current.as_mut().expect("opened above");
            let take = rest.len().min(FRAME_SAMPLES - writer.pending_len());
            writer.write(&rest[..take])?;
            rest = &rest[take..];
            if writer.pending_len() == 0 && writer.bytes_written() >= self.opts.part_cap_bytes {
                let full = self.current.take().expect("opened above");
                self.finished.push(full.finish()?);
            }
        }
        Ok(())
    }

    pub fn bytes_written(&self) -> u64 {
        let done: u64 = self.finished.iter().map(|f| f.bytes).sum();
        done + self
            .current
            .as_ref()
            .map_or(0, OggOpusWriter::bytes_written)
    }

    pub fn finish(mut self) -> Result<Vec<FinishedFile>> {
        if self.current.is_none() && self.finished.is_empty() {
            self.current = Some(self.open_part()?);
        }
        if let Some(last) = self.current.take() {
            self.finished.push(last.finish()?);
        }
        Ok(self.finished)
    }

    fn open_part(&mut self) -> Result<OggOpusWriter> {
        let name = naming::track_file(&self.base, self.kind, self.next_part);
        self.next_part += 1;
        OggOpusWriter::create(&self.dir.join(name), self.opts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rc-encoder-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sine(hz: f32, samples: usize) -> Vec<f32> {
        (0..samples)
            .map(|i| 0.3 * (2.0 * std::f32::consts::PI * hz * i as f32 / 48_000.0).sin())
            .collect()
    }

    #[test]
    fn two_second_sine_writes_a_two_second_file() {
        let dir = temp_dir();
        let path = dir.join("sine.ogg");
        let mut w = OggOpusWriter::create(&path, EncoderOpts::default()).unwrap();
        w.write(&sine(440.0, 96_000)).unwrap();
        let done = w.finish().unwrap();
        assert!(path.exists());
        assert!(
            (1950..=2050).contains(&done.duration_ms),
            "{}",
            done.duration_ms
        );
        assert_eq!(done.bytes, std::fs::metadata(&path).unwrap().len());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn file_has_ogg_pages_with_opus_head_and_tags() {
        let dir = temp_dir();
        let path = dir.join("hdr.ogg");
        let mut w = OggOpusWriter::create(&path, EncoderOpts::default()).unwrap();
        w.write(&sine(440.0, 4_800)).unwrap();
        w.finish().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..4], b"OggS");
        assert_eq!(&bytes[28..36], b"OpusHead");
        let tags_at = bytes.windows(8).position(|w| w == b"OpusTags").unwrap();
        assert!(tags_at > 36);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn input_split_across_odd_chunks_keeps_exact_length() {
        let dir = temp_dir();
        let path = dir.join("odd.ogg");
        let mut w = OggOpusWriter::create(&path, EncoderOpts::default()).unwrap();
        for chunk in sine(440.0, 48_000).chunks(1_000) {
            w.write(chunk).unwrap();
        }
        let done = w.finish().unwrap();
        assert_eq!(done.duration_ms, 1000);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn empty_recording_still_finishes_as_a_valid_file() {
        let dir = temp_dir();
        let path = dir.join("empty.ogg");
        let done = OggOpusWriter::create(&path, EncoderOpts::default())
            .unwrap()
            .finish()
            .unwrap();
        assert_eq!(done.duration_ms, 0);
        assert!(done.bytes > 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unsupported_options_are_rejected() {
        let dir = temp_dir();
        let path = dir.join("bad.ogg");
        for opts in [
            EncoderOpts {
                sample_rate: 44_100,
                ..EncoderOpts::default()
            },
            EncoderOpts {
                flush_ms: 10,
                ..EncoderOpts::default()
            },
            EncoderOpts {
                bitrate: 0,
                ..EncoderOpts::default()
            },
            EncoderOpts {
                part_cap_bytes: 0,
                ..EncoderOpts::default()
            },
        ] {
            assert!(matches!(
                OggOpusWriter::create(&path, opts),
                Err(Error::InvalidOptions(_))
            ));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn roller_rolls_to_numbered_parts_at_the_cap() {
        let dir = temp_dir();
        let opts = EncoderOpts {
            part_cap_bytes: 4096,
            ..EncoderOpts::default()
        };
        let mut roller = PartRoller::new(&dir, "base", TrackKind::Mic, opts);
        for chunk in sine(440.0, 144_000).chunks(7_000) {
            roller.write(chunk).unwrap();
        }
        let parts = roller.finish().unwrap();
        assert!(parts.len() >= 2, "{} parts", parts.len());
        assert_eq!(parts[0].path, dir.join("base - mic.ogg"));
        assert_eq!(parts[1].path, dir.join("base - mic part 2.ogg"));
        let total: u64 = parts.iter().map(|p| p.duration_ms).sum();
        assert_eq!(total, 3000, "parts must join with no lost or padded audio");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn roller_under_the_cap_writes_one_part_and_counts_bytes() {
        let dir = temp_dir();
        let mut roller = PartRoller::new(&dir, "base", TrackKind::Meeting, EncoderOpts::default());
        roller.write(&sine(660.0, 96_000)).unwrap();
        assert!(roller.bytes_written() > 0);
        let parts = roller.finish().unwrap();
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].path, dir.join("base - meeting.ogg"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn roller_with_no_audio_still_produces_part_one() {
        let dir = temp_dir();
        let parts = PartRoller::new(&dir, "base", TrackKind::Mic, EncoderOpts::default())
            .finish()
            .unwrap();
        assert_eq!(parts.len(), 1);
        assert!(parts[0].path.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
