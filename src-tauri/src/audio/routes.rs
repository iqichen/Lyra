//! Device identity and routing policy shared by enumeration and stream creation.
use super::StartConfig;
use crate::models::{AudioDeviceInfo as Device, DeviceKind as Kind};
use windows::Win32::Media::Audio::{
    DigitalAudioDisplayDevice, Headphones, Headset, Speakers, SPDIF,
};

pub(super) fn classify(name: &str, input: bool, form: Option<u32>) -> Kind {
    let lower = name.to_ascii_lowercase();
    let contains = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    if contains(&["vb-audio", "virtual cable", "cable input", "cable output"]) {
        return Kind::Cable;
    }
    if input {
        return Kind::Microphone;
    }
    let is = |value: i32| form == Some(value as u32);
    if is(DigitalAudioDisplayDevice.0)
        || is(SPDIF.0)
        || is(Speakers.0)
        || contains(&[
            "hdmi",
            "hisense",
            "speakers",
            "扬声器",
            "音箱",
            "display audio",
        ])
    {
        Kind::Speaker
    } else if is(Headphones.0)
        || is(Headset.0)
        || contains(&["headphone", "headset", "耳机", "耳麦"])
    {
        Kind::Headphones
    } else {
        Kind::Other
    }
}

// Old settings contain friendly names. Only accept a unique match when migrating.
fn selected<'a>(devices: &'a [Device], key: &str, input: bool) -> Option<&'a Device> {
    let mut matches = devices
        .iter()
        .filter(|d| d.is_input == input && (d.id == key || d.name == key));
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

pub(super) struct Route<'a> {
    pub mic: &'a Device,
    pub output: &'a Device,
    pub backing: Option<&'a Device>,
}

pub(super) fn resolve<'a>(devices: &'a [Device], cfg: &StartConfig) -> Result<Route<'a>, String> {
    let mic = match &cfg.input {
        Some(key) => selected(devices, key, true)
            .filter(|d| d.kind == Kind::Microphone)
            .ok_or("所选麦克风不可用，请插入耳麦或重新选择麦克风")?,
        None => devices
            .iter()
            .filter(|d| d.kind == Kind::Microphone)
            .max_by_key(|d| d.is_default)
            .ok_or("未检测到物理麦克风，请插入耳麦后刷新设备")?,
    };
    let output = match &cfg.output {
        Some(key) => selected(devices, key, false).ok_or("所选输出设备不可用，请刷新后重新选择")?,
        None if cfg.speaker_mode => return Err("请先指定外放设备".into()),
        None => devices
            .iter()
            .find(|d| d.is_default && d.kind == Kind::Headphones)
            .or_else(|| devices.iter().find(|d| d.kind == Kind::Headphones))
            .ok_or("未检测到耳机，请插入耳机后刷新，或切换到外放")?,
    };
    let allowed = if cfg.speaker_mode {
        matches!(output.kind, Kind::Speaker | Kind::Other)
    } else {
        matches!(output.kind, Kind::Headphones | Kind::Other)
    };
    if !allowed {
        return Err("输出类型与当前模式不符，请在耳机或外放列表重新选择".into());
    }
    let backing = match &cfg.bgm {
        _ if !cfg.exclusive_mode => None,
        Some(key) => Some(
            selected(devices, key, true)
                .filter(|d| d.kind == Kind::Cable)
                .ok_or("所选伴奏桥不可用，请重新选择 VB-Cable")?,
        ),
        None => devices.iter().find(|d| d.is_input && d.kind == Kind::Cable),
    };
    if cfg.speaker_mode && backing.is_none() {
        return Err("外放需要 VB-Cable 伴奏通道，请检查伴奏设置".into());
    }
    Ok(Route {
        mic,
        output,
        backing,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn device(name: &str, input: bool, default: bool) -> Device {
        Device {
            id: format!("id:{name}"),
            kind: classify(name, input, None),
            is_input: input,
            is_default: default,
            name: name.into(),
        }
    }

    #[test]
    fn routes_never_substitute_speakers_or_virtual_inputs() {
        let mut devices = vec![
            device("CABLE Output", true, true),
            device("Mic", true, false),
            device("HISENSE", false, true),
            device("Headphones", false, false),
            device("CABLE Input", false, false),
            device("Speakers", false, false),
        ];
        let mut cfg = StartConfig {
            input: None,
            output: None,
            bgm: None,
            exclusive_mode: true,
            speaker_mode: false,
        };
        let r = resolve(&devices, &cfg).unwrap();
        assert_eq!(r.mic.name, "Mic");
        assert_eq!(r.output.name, "Headphones");
        assert_eq!(r.backing.unwrap().name, "CABLE Output");
        for name in ["HISENSE", "Speakers", "CABLE Input", "missing"] {
            cfg.output = Some(name.into());
            assert!(resolve(&devices, &cfg).is_err());
        }
        cfg.output = Some("id:Headphones".into());
        cfg.input = Some("CABLE Output".into());
        assert!(resolve(&devices, &cfg).is_err());
        cfg.input = None;
        cfg.bgm = Some("Mic".into());
        assert!(resolve(&devices, &cfg).is_err());
        cfg.bgm = None;
        cfg.speaker_mode = true;
        assert!(resolve(&devices, &cfg).is_err());
        cfg.output = Some("id:HISENSE".into());
        assert!(resolve(&devices, &cfg).is_ok());
        devices.retain(|d| d.name != "HISENSE");
        assert!(resolve(&devices, &cfg).is_err());
        cfg.speaker_mode = false;
        cfg.output = None;
        devices.retain(|d| d.name != "Headphones");
        assert!(resolve(&devices, &cfg).is_err());
    }

    #[test]
    fn ids_disambiguate_duplicate_names_and_form_factor_protects_hdmi() {
        let mut devices = vec![device("USB", false, false), device("USB", false, false)];
        devices[1].id = "other".into();
        assert!(selected(&devices, "USB", false).is_none());
        assert_eq!(selected(&devices, "other", false).unwrap().id, "other");
        assert_eq!(
            classify("TV", false, Some(DigitalAudioDisplayDevice.0 as u32)),
            Kind::Speaker
        );
    }
}
