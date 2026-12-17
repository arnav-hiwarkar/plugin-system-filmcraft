//! Private, optional effect parameter. Playback never parses or requires this record.
use super::*;
use filmcraft_time::{FrameRate, TICKS_PER_SECOND};
use serde::{Deserialize, Serialize};

const KEY: &str = "craft_wipe_instance";
const LIMIT: usize = 2048;
const CHANGED: &str =
    "This wipe or its sources changed, or it has no supported review record. Keep the native transition or remove it before creating another.";

// Keep the rational too. Native frame_duration floors for non-integral tick rates.
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Timebase {
    numerator: i64,
    denominator: i64,
    ticks_per_second: i64,
    ticks_per_frame: Tick,
}

impl Timebase {
    pub fn label(self) -> String {
        format!("{}/{} fps · {} ticks/frame · {} ticks/s", self.numerator, self.denominator, self.ticks_per_frame.0, self.ticks_per_second)
    }

    pub fn capture(rate: FrameRate) -> Self {
        Self { numerator: rate.num, denominator: rate.den, ticks_per_second: TICKS_PER_SECOND, ticks_per_frame: rate.frame_duration() }
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Identity {
    pub id: String,
    pub version: [u64; 3],
    pub digest: String,
}

impl Identity {
    pub fn read(status: &crate::PluginReviewStatus) -> Self {
        Self { id: status.id.clone(), version: status.version.map(|v| v as u64), digest: status.digest.clone() }
    }
    pub fn check(&self, source: &Source) -> Result<(), String> {
        let status = source.current()?;
        if Self::read(&status) != *self {
            return Err("The package changed. Choose the original file and review again.".into());
        }
        Ok(())
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    schema: u8,
    pub package: Identity,
    sequence: ItemId,
    track: TrackId,
    id: TransitionId,
    inputs: [u64; 2],
    clips: [ClipId; 2],
    start: Tick,
    duration: Tick,
    pub timing: Timing,
    softness: u32,
    slant: u32,
    mirror: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    timebase: Option<Timebase>,
}

// Stable streaming FNV-1a over native inputs. An accidental-edit guard only.
// Never store media paths, clip data, package bytes or approval in the record.
pub(super) fn fingerprint(value: impl Serialize) -> Result<u64, String> {
    struct Hash(u64);
    impl std::io::Write for Hash {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            for &byte in bytes {
                self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x100000001b3);
            }
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut hash = Hash(0xcbf29ce484222325);
    serde_json::to_writer(&mut hash, &value).map_err(|_| CHANGED)?;
    Ok(hash.0)
}

impl Record {
    pub fn new(target: &Target, id: TransitionId, package: Identity, wipe: Wipe) -> Self {
        Self {
            schema: 2,
            timebase: Some(target.timebase),
            package,
            sequence: target.sequence,
            track: target.track,
            id,
            inputs: target.sides.each_ref().map(|side| side.input),
            clips: target.sides.each_ref().map(|side| side.clip),
            start: target.start,
            duration: target.end - target.start,
            timing: target.timing,
            softness: wipe.softness.to_bits(),
            slant: wipe.slant.to_bits(),
            mirror: wipe.reverse,
        }
    }

    pub fn legacy(&self) -> bool {
        self.schema == 1
    }

    // Preserve even the original f64 rounding of native controls across migration.
    pub fn migrate(&self, tr: &mut Transition, timebase: Timebase) -> Result<(), String> {
        if !self.legacy() || !self.matches(tr)? {
            return Err(CHANGED.into());
        }
        let upgraded = Self { schema: 2, timebase: Some(timebase), ..self.clone() };
        tr.effect.params.get_mut(KEY).ok_or(CHANGED)?.value = ParamValue::Text(upgraded.text()?);
        Ok(())
    }

    pub fn wipe(&self) -> Wipe {
        Wipe { softness: f32::from_bits(self.softness), slant: f32::from_bits(self.slant), reverse: self.mirror }
    }

    fn text(&self) -> Result<String, String> {
        let text = serde_json::to_string(self).map_err(|_| CHANGED)?;
        if text.len() > LIMIT {
            return Err(CHANGED.into());
        }
        Ok(text)
    }

    pub fn transition(&self) -> Result<Transition, String> {
        let wipe = self.wipe();
        wipe.validate().map_err(|_| CHANGED)?;
        let text = self.text()?;
        let mut effect = package_wipe_def().instance();
        for (key, value) in [
            ("softness", ParamValue::Float(wipe.softness.into())),
            ("slant", ParamValue::Float(wipe.slant.into())),
            ("mirror", ParamValue::Bool(wipe.reverse)),
            (KEY, ParamValue::Text(text)),
        ] {
            effect.params.insert(key.into(), Param::new(value));
        }
        Ok(Transition {
            id: self.id,
            effect,
            start: self.start,
            duration: self.duration,
            from: Some(self.clips[0]),
            to: Some(self.clips[1]),
            align: self.timing.align,
            reverse: false,
        })
    }

    pub fn matches(&self, tr: &Transition) -> Result<bool, String> {
        let mut expected = self.transition()?;
        // JSON readers can round a promoted f32 by a final f64 bit. Accept only
        // that drift, retaining strict comparison of keys, animation and flags.
        for key in ["softness", "slant"] {
            if let Some(ParamValue::Float(actual)) = tr.effect.params.get(key).map(|p| &p.value)
                && let Some(ParamValue::Float(value)) = expected.effect.params.get_mut(key).map(|p| &mut p.value)
                && value.to_bits().abs_diff(actual.to_bits()) <= 2
            {
                *value = *actual;
            }
        }
        Ok(expected == *tr)
    }

    pub fn selected(s: &Session) -> Result<Option<Self>, String> {
        let id = match s.state.transition_selection.as_slice() {
            [] => return Ok(None),
            [id] if s.state.selection.is_empty() => *id,
            _ => return Err("Select just one Package Wipe transition to edit it.".into()),
        };
        let q = s.active_sequence().ok_or(STALE)?;
        let mut matches = q.all_tracks().flat_map(|t| t.transitions.iter().filter(|x| x.id == id).map(move |x| (t.id, x)));
        let (track, tr) = matches.next().filter(|_| matches.next().is_none()).ok_or(STALE)?;
        let Some(ParamValue::Text(text)) = tr.effect.params.get(KEY).map(|p| &p.value) else { return Err(CHANGED.into()) };
        if text.len() > LIMIT {
            return Err(CHANGED.into());
        }
        #[derive(Deserialize)]
        struct Header {
            schema: u64,
        }
        let header: Header = serde_json::from_str(text).map_err(|_| CHANGED)?;
        if header.schema > 2 {
            return Err(format!("Wipe record v{} needs a newer FilmCraft. Keep the native transition or open it in a compatible editor.", header.schema));
        }
        let record: Self = serde_json::from_str(text).map_err(|_| CHANGED)?;
        match (record.schema, record.timebase) {
            (1, None) => {}
            (2, Some(saved)) if saved == Timebase::capture(q.settings.frame_rate) => {}
            (2, Some(_)) => return Err("The sequence timebase differs from this wipe. Restore the original frame rate or keep the native transition.".into()),
            _ => return Err(CHANGED.into()),
        }
        if record.track != track
            || Some(record.sequence) != s.state.active_sequence
            || !(3..=i64::from(i32::MAX)).contains(&record.timing.frames)
            || record.package.id.is_empty()
            || record.package.digest.is_empty()
            || record.package.id.chars().chain(record.package.digest.chars()).any(char::is_control)
            || !record.matches(tr)?
        {
            return Err(CHANGED.into());
        }
        Ok(Some(record))
    }

    pub fn check_inputs(&self, track: TrackId, sides: &[Side; 2], start: Tick, end: Tick) -> Result<(), String> {
        if start != self.start
            || end - start != self.duration
            || track != self.track
            || self.inputs != sides.each_ref().map(|side| side.input)
            || self.clips != sides.each_ref().map(|side| side.clip)
        {
            return Err(CHANGED.into());
        }
        Ok(())
    }
    pub fn id(&self) -> TransitionId {
        self.id
    }
    pub fn clips(&self) -> &[ClipId] {
        &self.clips
    }
}
