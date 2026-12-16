use filmcraft_export::{Av1Encoder, BitrateMode, ColorSignal, ExportSettings, Multiplexer};

pub(crate) fn check(s: &ExportSettings) -> Result<(), String> {
    if s.av1_encoder == Av1Encoder::Software || s.signal != ColorSignal::default() || s.effective_multiplexer() != Multiplexer::Mp4 {
        return Err("AMD AV1 requires hardware or Auto and BT.709 SDR in MP4".into());
    }
    if !matches!(s.bitrate_mode, BitrateMode::Cbr | BitrateMode::Vbr1Pass) || s.multipass || s.spatial_aq || s.lookahead.is_some() {
        return Err("AMD AV1 supports CBR or one-pass VBR without multipass, spatial AQ or lookahead".into());
    }
    Ok(())
}

pub(crate) fn timing(index: u64, fps: (u32, u32)) -> Result<(i64, i64), String> {
    let at = |i: u128| {
        let time = (i * u128::from(fps.1) * 10_000_000).checked_div(u128::from(fps.0))?;
        i64::try_from(time).ok()
    };
    let i = u128::from(index);
    match (at(i), at(i + 1)) {
        (Some(start), Some(end)) if end > start => Ok((start, end - start)),
        _ => Err("invalid AMF presentation time".into()),
    }
}

#[derive(Default)]
pub(crate) struct Unit<'a> {
    pub(crate) sequence: Option<(&'a [u8], &'a [u8])>,
    pub(crate) frame_key: Option<bool>,
}

pub(crate) fn unit(mut bytes: &[u8]) -> Option<Unit<'_>> {
    let mut result = Unit::default();
    while let Some(&header) = bytes.first() {
        if header & 0x83 != 2 {
            return None;
        }
        let mut pos = 1 + usize::from(header & 4 != 0);
        let mut len = 0u64;
        for n in 0..8 {
            let b = *bytes.get(pos)?;
            pos += 1;
            len |= u64::from(b & 127) << (7 * n);
            if b & 128 == 0 {
                break;
            }
            if n == 7 {
                return None;
            }
        }
        let end = pos.checked_add(usize::try_from(len).ok()?)?;
        let payload = bytes.get(pos..end)?;
        match (header >> 3) & 15 {
            1 => result.sequence = Some((bytes.get(..end)?, payload)),
            3 | 6 if result.frame_key.is_none() => result.frame_key = Some(*payload.first()? & 0xe0 == 0),
            _ => {}
        }
        bytes = bytes.get(end..)?;
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::{check, timing};
    use filmcraft_export::{Av1Encoder, BitrateMode, ColorSignal, ExportSettings, Format, Multiplexer};

    #[test]
    fn amf_av1_requires_a_picture_beyond_the_sequence_header() {
        let mut bytes = vec![0x12, 0, 0x0a, 1, 0];
        assert!(super::unit(&bytes).unwrap().frame_key.is_none());
        bytes.extend_from_slice(&[0x32, 1, 0x20]);
        let parsed = super::unit(&bytes).unwrap();
        assert!(parsed.sequence.is_some());
        assert_eq!(parsed.frame_key, Some(false));
        bytes.extend_from_slice(&[0x32, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0]);
        assert!(super::unit(&bytes).is_none());
        assert!(super::unit(&[0x32, 3, 0x10]).is_none());
    }

    #[test]
    fn amf_av1_declines_incompatible_requests() {
        let s = ExportSettings { format: Format::Av1, bitrate_mode: BitrateMode::Vbr1Pass, ..Default::default() };
        assert!(check(&s).is_ok());
        assert!(check(&ExportSettings { bitrate_mode: BitrateMode::Cbr, ..s.clone() }).is_ok());
        for request in [
            ExportSettings { av1_encoder: Av1Encoder::Software, ..s.clone() },
            ExportSettings { signal: ColorSignal::PQ, ..s.clone() },
            ExportSettings { multiplexer: Multiplexer::Mkv, ..s.clone() },
            ExportSettings { bitrate_mode: BitrateMode::Cqp, ..s.clone() },
            ExportSettings { bitrate_mode: BitrateMode::Crf, ..s.clone() },
            ExportSettings { lookahead: Some(8), ..s.clone() },
            ExportSettings { spatial_aq: true, ..s.clone() },
            ExportSettings { multipass: true, ..s },
        ] {
            assert!(check(&request).is_err());
        }
    }

    #[test]
    fn amf_av1_fractional_frames_meet_the_audio_clock_after_ten_hours() {
        let fps = (30_000, 1001);
        let frames = 36 * 30_000;
        let (start, duration) = timing(frames - 1, fps).unwrap();
        assert_eq!(start + duration, timing(frames, fps).unwrap().0);
        assert_eq!((start + duration) * 48_000 / 10_000_000, 36 * 1001 * 48_000);
        assert!(timing(u64::MAX, fps).is_err());
        assert!(timing(0, (0, 1)).is_err());
    }
}
