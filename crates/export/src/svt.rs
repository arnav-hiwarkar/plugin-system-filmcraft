//! Optional software AV1. Registered platform encoders get first refusal.
use super::{
    BitrateMode, ColorSignal, EncodedPacket, EncoderFrame, ExportError, ExportSettings, FrameRate, Matrix, Multiplexer, Result, SampleEntry, VideoEncoder,
};
use craft_encode::{Config, Packet, Rate, Svt};
use filmcraft_isobmff::Av1Config;

struct Encoder {
    svt: Svt,
    config: Config,
    entry: SampleEntry,
    scratch: Planes,
}

pub(crate) fn validate(s: &ExportSettings) -> Result<Rate> {
    if s.effective_multiplexer() != Multiplexer::Mp4 {
        return Err(ExportError::Unsupported("Software AV1 requires MP4. MKV needs a hardware AV1 encoder.".into()));
    }
    if s.keyframe_distance.is_some_and(|k| !(1..=10_000).contains(&k)) {
        return Err(ExportError::Unsupported("Software AV1 keyframe distance must be 1 to 10000 frames".into()));
    }
    if s.multipass || s.spatial_aq || s.lookahead.is_some() {
        return Err(ExportError::Unsupported("Software AV1 cannot use hardware multipass, spatial AQ or lookahead settings".into()));
    }
    if s.max_bitrate_kbps.is_some() {
        return Err(ExportError::Unsupported("Software AV1 cannot enforce a maximum bitrate. Remove the maximum bitrate.".into()));
    }
    match s.bitrate_mode {
        BitrateMode::Vbr1Pass if (1..=100_000).contains(&s.bitrate_kbps) => Ok(Rate::Kbps(s.bitrate_kbps)),
        BitrateMode::Vbr1Pass => Err(ExportError::Unsupported("Software AV1 needs a target of 1 to 100000 kbps".into())),
        BitrateMode::Crf if (1.0..=63.0).contains(&s.crf) && s.crf.fract() == 0.0 => Ok(Rate::Crf(s.crf as u8)),
        BitrateMode::Crf => Err(ExportError::Unsupported("Software AV1 needs a whole-number CRF from 1 to 63".into())),
        _ => Err(ExportError::Unsupported("Software AV1 supports one-pass VBR or CRF only".into())),
    }
}

pub(crate) fn unavailable() -> &'static str {
    if !cfg!(any(target_os = "linux", target_os = "macos")) {
        "Software AV1 requires a macOS or Linux host."
    } else if std::env::var_os("CRAFT_SVT_AV1").as_deref() != Some(std::ffi::OsStr::new("1")) {
        "Start the host with CRAFT_SVT_AV1=1 to enable software AV1."
    } else {
        "SvtAv1EncApp was not found in a supported system location."
    }
}

fn error(e: std::io::Error) -> ExportError {
    if e.kind() == std::io::ErrorKind::Interrupted { ExportError::Cancelled } else { ExportError::Encode(format!("SVT-AV1: {e}")) }
}

pub(crate) fn open(width: u32, height: u32, fps: FrameRate, s: &ExportSettings) -> Result<Box<dyn VideoEncoder>> {
    if s.pixel_aspect.is_some_and(|(n, d)| n != d) {
        return Err(ExportError::Unsupported("Software AV1 requires square pixels".into()));
    }
    let signal = s.signal;
    let depth = match signal {
        ColorSignal::PQ | ColorSignal::HLG => 10,
        x if x == ColorSignal::default() => 8,
        _ => return Err(ExportError::Unsupported("Software AV1 requires 8-bit BT.709 or 10-bit BT.2020 PQ/HLG".into())),
    };
    let component = |n| u32::try_from(n).map_err(|_| ExportError::Unsupported("Invalid AV1 frame rate".into()));
    let config = Config {
        width,
        height,
        fps_num: component(fps.num)?,
        fps_den: component(fps.den)?,
        depth,
        keyint: s.keyframe_distance.unwrap_or_else(|| (fps.num as f64 * 2.0 / fps.den.max(1) as f64).round().max(1.0) as u32),
        rate: validate(s)?,
        color: [signal.primaries, signal.transfer, signal.matrix],
        level: None,
    };
    let svt = Svt::new(config).map_err(error)?;
    let entry = entry(&svt, config)?;
    Ok(Box::new(Encoder { svt, config, entry, scratch: Planes::default() }))
}

fn entry(svt: &Svt, c: Config) -> Result<SampleEntry> {
    let av1 = Av1Config::parse(svt.av1c()).map_err(|e| ExportError::Encode(format!("SVT-AV1 configuration: {e}")))?;
    let mut entry = SampleEntry::av1(av1, c.width as u16, c.height as u16);
    let [primaries, transfer, matrix] = c.color;
    ColorSignal { primaries, transfer, matrix }.apply_to(&mut entry, false);
    Ok(entry)
}

#[derive(Default)]
struct Planes {
    bytes: [Vec<u8>; 3],
    words: [Vec<[u8; 2]>; 3],
}

impl Planes {
    fn convert(&mut self, f: &EncoderFrame, c: Config) -> Result<[&[u8]; 3]> {
        let (w, h) = (c.width as usize, c.height as usize);
        if (f.width, f.height) != (c.width, c.height) {
            return Err(ExportError::Encode("Software AV1 picture dimensions changed".into()));
        }
        match (c.depth, f.hdr) {
            (8, None) if f.rgba.len() == w * h * 4 => {
                let [y, u, v] = &mut self.bytes;
                super::rgba_to_yuv420_8(f.rgba, w, h, y, u, v);
            }
            (10, Some(rgb)) if rgb.len() == w * h * 3 => {
                let [y, u, v] = &mut self.words;
                let (kr, kb) = ColorSignal::PQ.kr_kb();
                super::convert::write_yuv420_10(rgb, w, h, Matrix::new(kr, kb), [y, u, v], u16::to_le_bytes)?;
                return Ok(self.words.each_ref().map(|plane| plane.as_flattened()));
            }
            _ => return Err(ExportError::Unsupported("Software AV1 needs RGBA8 for 8-bit SDR or RGB floats for 10-bit HDR".into())),
        }
        Ok(self.bytes.each_ref().map(Vec::as_slice))
    }
}

fn packets(batch: Vec<Packet>, duration: u32) -> Vec<EncodedPacket> {
    batch.into_iter().map(|Packet { data, key }| EncodedPacket { data, key, duration, composition_offset: 0 }).collect()
}

impl VideoEncoder for Encoder {
    fn set_cancel(&mut self, cancel: std::sync::Arc<std::sync::atomic::AtomicBool>) {
        self.svt.set_cancel(cancel);
    }
    fn id(&self) -> &'static str {
        "svt_av1"
    }
    fn sample_entry(&self) -> SampleEntry {
        self.entry.clone()
    }
    fn timescale(&self) -> u32 {
        self.config.fps_num
    }
    fn encode(&mut self, f: &EncoderFrame) -> Result<Vec<EncodedPacket>> {
        let frame = super::timed(super::Stage::Convert, || self.scratch.convert(f, self.config))?;
        Ok(packets(self.svt.planes(&frame).map_err(error)?, self.config.fps_den))
    }
    fn flush(&mut self) -> Result<Vec<EncodedPacket>> {
        let batch = self.svt.finish().map_err(error)?;
        self.entry = entry(&self.svt, self.config)?;
        Ok(packets(batch, self.config.fps_den))
    }
    fn final_sample_entry(&self) -> Option<SampleEntry> {
        Some(self.sample_entry())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn software_rates_and_container_are_checked_before_launch() {
        let mut s = ExportSettings { format: crate::Format::Av1, bitrate_kbps: 8000, ..Default::default() };
        assert!(matches!(validate(&s), Ok(Rate::Kbps(8000))));
        s.multiplexer = Multiplexer::Mkv;
        assert!(validate(&s).unwrap_err().to_string().contains("MP4"));
        s.multiplexer = Multiplexer::Mp4;
        s.max_bitrate_kbps = Some(9000);
        assert!(validate(&s).is_err());
        s.max_bitrate_kbps = None;
        for mode in [BitrateMode::Cbr, BitrateMode::Vbr2Pass, BitrateMode::Cqp] {
            s.bitrate_mode = mode;
            assert!(validate(&s).is_err());
        }
        s.bitrate_mode = BitrateMode::Crf;
        for q in [0.0, 12.5, 64.0, f32::NAN] {
            s.crf = q;
            assert!(validate(&s).is_err());
        }
        s.crf = 63.0;
        assert!(matches!(validate(&s), Ok(Rate::Crf(63))));
    }

    #[test]
    fn av1_hdr_reused_planes_match_native_words() {
        let c = Config { width: 6, height: 4, depth: 10, fps_num: 24, fps_den: 1, color: [9, 18, 9], keyint: 48, rate: Rate::Crf(32), level: None };
        let mut planes = Planes::default();
        let (kr, kb) = ColorSignal::HLG.kr_kb();
        for offset in [0, 17, 55] {
            let rgb: Vec<_> = (0..72).map(|i| ((i + offset) % 73) as f32 / 72.0).collect();
            let frame = EncoderFrame { width: 6, height: 4, rgba: &[], hdr: Some(&rgb), index: 0 };
            let mut expected = [Vec::new(), Vec::new(), Vec::new()];
            let [y, u, v] = &mut expected;
            super::super::rgbf_to_yuv420_10(&rgb, 6, 4, Matrix::new(kr, kb), y, u, v).unwrap();
            for (got, words) in planes.convert(&frame, c).unwrap().into_iter().zip(expected) {
                assert_eq!(got, words.into_iter().flat_map(u16::to_le_bytes).collect::<Vec<_>>());
            }
        }
    }

    #[test]
    fn limited_black_is_planar_and_hdr_samples_are_little_endian() {
        let c = Config { width: 2, height: 2, depth: 8, fps_num: 24000, fps_den: 1001, color: [1, 1, 1], keyint: 48, rate: Rate::Crf(32), level: None };
        let planes = |f: &EncoderFrame, config| Planes::default().convert(f, config).map(|p| p.concat());
        let sdr = EncoderFrame { width: 2, height: 2, rgba: &[0; 16], hdr: None, index: 0 };
        assert_eq!(planes(&sdr, c).unwrap(), [16, 16, 16, 16, 128, 128]);
        let hdr = EncoderFrame { rgba: &[], hdr: Some(&[0.0; 12]), ..sdr };
        assert!(planes(&hdr, c).is_err());
        assert_eq!(planes(&hdr, Config { depth: 10, color: [9, 16, 9], ..c }).unwrap(), [64, 0, 64, 0, 64, 0, 64, 0, 0, 2, 0, 2]);
        assert!(planes(&hdr, Config { depth: 12, ..c }).is_err());
    }
}
