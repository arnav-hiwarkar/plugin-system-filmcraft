//! Resolve the exact HEVC signal before opening a session. Once a session
//! accepts the job its stream belongs to it alone, including any errors.
fn open_hevc<T, E>(
    hdr: bool,
    nvidia_available: impl FnOnce(bool) -> bool,
    nvidia: impl FnOnce() -> Option<Result<T, E>>,
    amd: impl FnOnce() -> Option<Result<T, E>>,
) -> Option<Result<T, E>> {
    if nvidia_available(hdr) {
        match nvidia() {
            accepted @ Some(Ok(_)) => accepted,
            decline => amd().or(decline),
        }
    } else {
        // A cached negative probe must not prevent a newly available card
        // from accepting a job if AMD cannot create the session either.
        amd().or_else(nvidia)
    }
}

#[cfg(target_os = "windows")]
pub(super) fn factory(
    format: filmcraft_export::Format,
    w: u32,
    h: u32,
    rate: filmcraft_time::FrameRate,
    settings: &filmcraft_export::ExportSettings,
) -> Option<filmcraft_export::Result<Box<dyn filmcraft_export::VideoEncoder>>> {
    use crate::{amf, nvenc};
    use filmcraft_export::Format;
    let nv = || nvenc::export::factory(format, w, h, rate, settings);
    match format {
        Format::Hevc => open_hevc(
            settings.signal.is_hdr(),
            |hdr| if hdr { nvenc::hevc_hdr_available() } else { nvenc::hevc_available() },
            nv,
            || amf::export::direct_factory(format, w, h, rate, settings),
        ),
        Format::H264 => amf::export::factory(format, w, h, rate, settings).or_else(nv),
        _ => nv(),
    }
}

#[cfg(test)]
mod tests {
    use super::open_hevc;
    #[test]
    fn main_only_card_does_not_shadow_main10_and_failed_setup_can_fall_through() {
        let probe = |hdr: bool| !hdr;
        let nv = || Some(Ok::<_, &str>("nv"));
        let amd = || Some(Ok("amd"));
        assert_eq!(open_hevc(true, probe, nv, amd), Some(Ok("amd")));
        assert_eq!(open_hevc(false, probe, nv, || panic!("unexpected second open")), Some(Ok("nv")));
        assert_eq!(open_hevc(true, |_| true, || Some(Err("busy")), amd), Some(Ok("amd")));
        assert_eq!(open_hevc(true, |_| true, || Some(Err::<(), _>("busy")), || None), Some(Err("busy")));
        assert_eq!(open_hevc(true, |_| false, nv, || None), Some(Ok("nv")));
    }
}
