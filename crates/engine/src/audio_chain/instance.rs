use super::*;
use crate::{PluginReviewStatus, plugin_review::PackageSource};
use craft_plugin_review::{
    library::{Catalog, Host},
    recovery,
};
use filmcraft_project::{Param, ParamValue};
use serde::{Deserialize, Serialize};

const KEY: &str = "craft_audio_instance";
const LIMIT: usize = 512;
const SCHEMA: u8 = 1;
const UNKNOWN: &str = "Unrecognized audio package record. Keep the native sound or replace the chain.";
const CHANGED: &str = "The package changed. Choose the original ID, version and digest to edit the saved sound.";

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Saved {
    schema: u8,
    id: String,
    version: [u32; 3],
    digest: String,
    wet: u8,
}

impl Saved {
    pub fn label(&self) -> String {
        let [a, b, c] = self.version;
        format!("{} {a}.{b}.{c} · {}% Wet · {}", self.id, self.wet, self.digest)
    }

    pub fn same_id(&self, status: &PluginReviewStatus) -> bool {
        self.id == status.id
    }

    pub fn matches(&self, status: &PluginReviewStatus) -> bool {
        self.same_id(status) && self.version == status.version && self.digest == status.digest
    }

    pub fn resolve<'a>(&self, catalog: &'a Catalog) -> Recovery<'a> {
        let saved = recovery::Saved { id: &self.id, version: Some(self.version), digest: &self.digest, schema: self.schema };
        recovery::resolve(Some(saved), SCHEMA, Host::FilmCraft, catalog)
    }

    pub(super) fn attach(effect: &mut EffectInstance, status: &PluginReviewStatus, wet: u8) -> Result<(), String> {
        let saved = Self { schema: SCHEMA, id: status.id.clone(), version: status.version, digest: status.digest.clone(), wet };
        let text = serde_json::to_string(&saved).map_err(|_| UNKNOWN)?;
        if text.len() > LIMIT {
            return Err(UNKNOWN.into());
        }
        effect.params.insert(KEY.into(), Param::new(ParamValue::Text(text)));
        Ok(())
    }

    fn read(effect: &EffectInstance) -> Result<Option<Self>, String> {
        let Some(param) = effect.param(KEY) else { return Ok(None) };
        let ParamValue::Text(text) = &param.value else { return Err(UNKNOWN.into()) };
        if text.len() > LIMIT || param.is_animated() {
            return Err(UNKNOWN.into());
        }
        #[derive(Deserialize)]
        struct Header {
            schema: u64,
        }
        let header: Header = serde_json::from_str(text).map_err(|_| UNKNOWN)?;
        if header.schema > u64::from(SCHEMA) {
            return Err(format!("Audio record v{} needs a newer FilmCraft. Keep the native sound or review a replacement.", header.schema));
        }
        let saved: Self = serde_json::from_str(text).map_err(|_| UNKNOWN)?;
        if saved.schema != SCHEMA
            || saved.wet > 100
            || saved.id.len() > 64
            || !saved.id.contains('.')
            || saved.id.split('.').any(|part| !part.starts_with(|c: char| c.is_ascii_alphanumeric()) || !part.ends_with(|c: char| c.is_ascii_alphanumeric()))
            || !saved.id.bytes().all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' | b'_'))
            || saved.digest.len() != 64
            || !saved.digest.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        {
            return Err(UNKNOWN.into());
        }
        Ok(Some(saved))
    }
}

#[derive(Clone)]
pub(super) struct Edit {
    source: Arc<PackageSource>,
    saved: Saved,
}

impl Edit {
    pub(super) fn check(&self) -> Result<(), String> {
        if !self.saved.matches(&self.source.current()?) {
            return Err(CHANGED.into());
        }
        Ok(())
    }
}

impl Consent {
    pub fn saved_wet(&self) -> Option<u8> {
        self.edit.as_ref().map(|edit| edit.saved.wet)
    }
}

impl Target {
    pub(super) fn existing(&self) -> Result<Option<(usize, &EffectInstance)>, String> {
        let mut chains = self.clip.effects.iter().enumerate().filter(|(_, e)| e.effect == AUDIO_CHAIN);
        let first = chains.next();
        if chains.next().is_some() {
            return Err("Multiple Audio Chains. Remove duplicates in Effect Controls first.".into());
        }
        Ok(first)
    }

    pub fn saved(&self) -> Result<Option<Saved>, String> {
        self.existing()?.map_or(Ok(None), |(_, effect)| Saved::read(effect))
    }

    pub fn has_chain(&self) -> bool {
        matches!(self.existing(), Ok(Some(_)))
    }

    pub fn remove(&self, s: &mut Session) -> Result<(), String> {
        self.check(s)?;
        let (index, _) = self.existing()?.ok_or(STALE)?;
        if Self::capture(s)? != *self {
            return Err(STALE.into());
        }
        s.clear_plugin_review();
        s.execute("effects.remove", serde_json::json!({"clip":self.clip.id.0,"index":index})).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn edit(&self, s: &mut Session, package: Package<'_>) -> Result<Consent, String> {
        s.clear_plugin_review();
        self.check(s)?;
        let saved = self.saved()?.ok_or(UNKNOWN)?;
        let source = match &package {
            Package::File(path) => PackageSource::File(path.to_path_buf()),
            Package::Library(entry) => PackageSource::Library(Box::new((**entry).clone())),
        };
        let offer = s.open_tool(package).map_err(|reason| {
            s.clear_plugin_review();
            format!("Cannot review the saved audio package. Locate the original or choose a replacement. {reason}")
        })?;
        if !saved.matches(&offer.status) {
            s.clear_plugin_review();
            return Err(CHANGED.into());
        }
        let mut consent = self.review_tool(s, offer)?;
        let result: Result<Consent, String> = (|| {
            let (text, _) = consent.recipe.encode(self, s, saved.wet)?;
            let mut expected = EffectInstance::new_audio_chain(text);
            Saved::attach(&mut expected, &consent.package().ok_or(UNKNOWN)?.status, saved.wet)?;
            let (_, actual) = self.existing()?.ok_or(STALE)?;
            expected.enabled = actual.enabled;
            if expected != *actual {
                return Err("The native audio settings changed. Review a replacement or keep the saved sound.".into());
            }
            consent.edit = Some(Edit { source: Arc::new(source), saved });
            Ok(consent)
        })();
        result.inspect_err(|_| s.clear_plugin_review())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_records_leave_native_chain_intact() {
        let mut effect = EffectInstance::new_audio_chain("native".into());
        let native = effect.clone();
        for text in [
            format!(r#"{{"schema":1,"id":"studio.voice","version":[1,0,0],"digest":"{}","wet":50}}{}"#, "a".repeat(64), " ".repeat(LIMIT)),
            format!(r#"{{"schema":2,"id":"studio.voice","version":[1,0,0],"digest":"{}","wet":50}}"#, "a".repeat(64)),
            format!(r#"{{"schema":1,"id":"studio.voice","version":[1,0,0],"digest":"{}","wet":101}}"#, "a".repeat(64)),
        ] {
            effect.params.insert(KEY.into(), Param::new(ParamValue::Text(text)));
            assert!(Saved::read(&effect).is_err());
            assert_eq!(effect.param("chain"), native.param("chain"));
        }
    }
}
