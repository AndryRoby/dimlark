// Window texts in English and Slovak. The language follows Windows unless config.json says "en" or "sk".
// This is the only source file with Slovak text; the log and the command line are English only.

use crate::logic::time_text;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    En,
    Sk,
}

/// Keys of all window texts. `{0}`, `{1}`, `{2}` are filled by `fmt`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum T {
    TrayTip,
    MenuSettings,
    MenuQuit,
    AllMonitors,
    AllMonitorsHint,
    NoDdcMonitor,
    NoDdcHint,
    DdcUnavailable,
    WriteFailed,
    PosMain,
    PosLeft,
    PosRight,
    PosTop,
    PosBottom,
    EveningDimming,
    EveningPlan,
    EveningPlanShort,
    EveningNow,
    EveningSkipped,
    MorningBack,
    MorningTo,
    NightLight,
    NightWindows,
    NightScheduleHint,
    NightCantControl,
    NightOpenSettings,
    FooterAll,
    OsdEveningOn,
    OsdEveningOff,
    OsdNight,
    OsdNightOff,
    OsdNightFailed,
    SettingsTitle,
    TabHotkeys,
    TabEvening,
    TabStartup,
    HotkeyTaken,
    HkAllBrighter,
    HkAllDarker,
    HkOne,
    HkOneSub,
    HkEvening,
    HkNight,
    HkOff,
    RecordNew,
    RecordDarker,
    WheelRow,
    WheelSub,
    EveningRow,
    EveningSub,
    From,
    To,
    MorningRow,
    MorningLevels,
    MorningLevelsSub,
    MorningBeforeEvening,
    NightScheduleRow,
    NightScheduleOn,
    NightScheduleOff,
    NightStrengthRow,
    NightStrengthSub,
    NightStrengthSubOff,
    StartWithWindows,
    StartWithWindowsSub,
    StartupError,
    StartupOther,
    SaveFailed,
    LanguageRow,
    LangAuto,
    LangEn,
    LangSk,
    On,
    Off,
}

/// Every key once, for the tests.
pub const ALL: [T; 73] = [
    T::TrayTip,
    T::MenuSettings,
    T::MenuQuit,
    T::AllMonitors,
    T::AllMonitorsHint,
    T::NoDdcMonitor,
    T::NoDdcHint,
    T::DdcUnavailable,
    T::WriteFailed,
    T::PosMain,
    T::PosLeft,
    T::PosRight,
    T::PosTop,
    T::PosBottom,
    T::EveningDimming,
    T::EveningPlan,
    T::EveningPlanShort,
    T::EveningNow,
    T::EveningSkipped,
    T::MorningBack,
    T::MorningTo,
    T::NightLight,
    T::NightWindows,
    T::NightScheduleHint,
    T::NightCantControl,
    T::NightOpenSettings,
    T::FooterAll,
    T::OsdEveningOn,
    T::OsdEveningOff,
    T::OsdNight,
    T::OsdNightOff,
    T::OsdNightFailed,
    T::SettingsTitle,
    T::TabHotkeys,
    T::TabEvening,
    T::TabStartup,
    T::HotkeyTaken,
    T::HkAllBrighter,
    T::HkAllDarker,
    T::HkOne,
    T::HkOneSub,
    T::HkEvening,
    T::HkNight,
    T::HkOff,
    T::RecordNew,
    T::RecordDarker,
    T::WheelRow,
    T::WheelSub,
    T::EveningRow,
    T::EveningSub,
    T::From,
    T::To,
    T::MorningRow,
    T::MorningLevels,
    T::MorningLevelsSub,
    T::MorningBeforeEvening,
    T::NightScheduleRow,
    T::NightScheduleOn,
    T::NightScheduleOff,
    T::NightStrengthRow,
    T::NightStrengthSub,
    T::NightStrengthSubOff,
    T::StartWithWindows,
    T::StartWithWindowsSub,
    T::StartupError,
    T::StartupOther,
    T::SaveFailed,
    T::LanguageRow,
    T::LangAuto,
    T::LangEn,
    T::LangSk,
    T::On,
    T::Off,
];

/// The text template of a key in a language.
pub fn text(lang: Lang, key: T) -> &'static str {
    let (en, sk) = match key {
        T::TrayTip => ("dimlark: {0}", "dimlark: {0}"),
        T::MenuSettings => ("Settings", "Nastavenia"),
        T::MenuQuit => ("Quit", "Ukončiť"),
        T::AllMonitors => ("All monitors", "Všetky monitory"),
        T::AllMonitorsHint => ("Moves all of them at once, the differences stay.", "Posúva všetky naraz, rozdiely medzi nimi ostanú."),
        T::NoDdcMonitor => ("No monitor with DDC/CI", "Žiadny monitor s DDC/CI"),
        T::NoDdcHint => ("Turn on DDC/CI in the monitor's own menu.", "Zapni DDC/CI v menu monitora."),
        T::DdcUnavailable => ("DDC/CI not available", "DDC/CI nefunguje"),
        T::WriteFailed => ("write failed", "zápis zlyhal"),
        T::PosMain => ("Main", "Hlavný"),
        T::PosLeft => ("Left", "Ľavý"),
        T::PosRight => ("Right", "Pravý"),
        T::PosTop => ("Top", "Horný"),
        T::PosBottom => ("Bottom", "Dolný"),
        T::EveningDimming => ("Evening dimming", "Večerné stmievanie"),
        T::EveningPlan => ("from {0} to {1}, {2}", "od {0} na {1}, {2}"),
        T::EveningPlanShort => ("{0} to {1}, {2}", "{0} na {1}, {2}"),
        T::EveningNow => ("evening now, {0}", "teraz večer, {0}"),
        T::EveningSkipped => ("skipped today (first start), from tomorrow {0}", "dnes vynechané (prvé spustenie), od zajtra {0}"),
        T::MorningBack => ("morning at {0} back", "ráno o {0} späť"),
        T::MorningTo => ("morning at {0} to {1}", "ráno o {0} na {1}"),
        T::NightLight => ("Night light", "Nočné osvetlenie"),
        T::NightWindows => ("Strength of the Windows Night light", "Sila Nočného osvetlenia Windows"),
        T::NightScheduleHint => ("schedule in Windows", "plán vo Windows"),
        T::NightCantControl => ("Can't control Windows Night light", "Nočné osvetlenie Windows sa nedá ovládať"),
        T::NightOpenSettings => ("Open Windows settings", "Otvoriť nastavenia Windows"),
        T::FooterAll => ("all ±10%", "všetky ±10 %"),
        T::OsdEveningOn => ("Evening dimming on", "Večerné stmievanie zapnuté"),
        T::OsdEveningOff => ("Evening dimming off", "Večerné stmievanie vypnuté"),
        T::OsdNight => ("Night light {0}", "Nočné osvetlenie {0}"),
        T::OsdNightOff => ("Night light off", "Nočné osvetlenie vypnuté"),
        T::OsdNightFailed => ("Night light failed", "Nočné osvetlenie zlyhalo"),
        T::SettingsTitle => ("Settings", "Nastavenia"),
        T::TabHotkeys => ("Keyboard shortcuts", "Klávesové skratky"),
        T::TabEvening => ("Evening", "Večer"),
        T::TabStartup => ("Startup", "Spustenie"),
        T::HotkeyTaken => ("another program uses this shortcut, pick another", "skratku používa iný program, vyber inú"),
        T::HkAllBrighter => ("All monitors 10% brighter", "Všetky monitory jasnejšie o 10 %"),
        T::HkAllDarker => ("All monitors 10% darker", "Všetky monitory tmavšie o 10 %"),
        T::HkOne => ("Only the monitor under the mouse", "Len monitor pod myšou"),
        T::HkOneSub => ("brighter and darker by 10%", "jasnejšie a tmavšie o 10 %"),
        T::HkEvening => ("Evening dimming on and off", "Večerné stmievanie zapnúť a vypnúť"),
        T::HkNight => ("Night light on and off", "Nočné osvetlenie zapnúť a vypnúť"),
        T::HkOff => ("off", "vypnutá"),
        T::RecordNew => ("Press a new shortcut, Esc cancels", "Stlač novú skratku, Esc zruší"),
        T::RecordDarker => ("Press the shortcut for darker, Esc cancels", "Stlač skratku pre tmavšie, Esc zruší"),
        T::WheelRow => ("Mouse wheel over the tray icon", "Koliesko nad ikonou v lište"),
        T::WheelSub => ("all monitors by this step", "všetky monitory o tento krok"),
        T::EveningRow => ("Evening dimming", "Večerné stmievanie"),
        T::EveningSub => ("brightness changes smoothly over {0} minutes", "jas sa mení plynulo {0} minút"),
        T::From => ("From", "Od"),
        T::To => ("to", "na"),
        T::MorningRow => ("Morning", "Ráno"),
        T::MorningLevels => ("Morning brightness", "Ráno sa vráti na"),
        T::MorningLevelsSub => ("a manual change does not alter it", "ručná zmena ho nezmení"),
        T::MorningBeforeEvening => ("as before the evening", "ako pred večerom"),
        T::NightScheduleRow => ("Night light schedule", "Plán Nočného osvetlenia"),
        T::NightScheduleOn => ("Windows turns it on by itself: on", "Windows ho zapína sám: zapnuté"),
        T::NightScheduleOff => ("Windows turns it on by itself: off", "Windows ho zapína sám: vypnuté"),
        T::NightStrengthRow => ("Night light strength", "Sila Nočného osvetlenia"),
        T::NightStrengthSub => ("the same as in Windows settings", "rovnaká ako v nastaveniach Windows"),
        T::NightStrengthSubOff => ("Night light is off, used once it is on", "Nočné osvetlenie je vypnuté, platí po zapnutí"),
        T::StartWithWindows => ("Start with Windows", "Spustiť s Windows"),
        T::StartWithWindowsSub => ("adds a shortcut to your Startup folder", "pridá odkaz do priečinka Po spustení"),
        T::StartupError => ("the shortcut cannot be changed: {0}", "odkaz sa nedá zmeniť: {0}"),
        T::StartupOther => ("the Startup shortcut points to another program", "odkaz pri štarte ukazuje na iný program"),
        T::SaveFailed => ("Not saved: {0}", "Neuložené: {0}"),
        T::LanguageRow => ("Language", "Jazyk"),
        T::LangAuto => ("Automatic (Windows)", "Automaticky (podľa Windows)"),
        T::LangEn => ("English", "English"),
        T::LangSk => ("Slovenčina", "Slovenčina"),
        T::On => ("On", "Zapnuté"),
        T::Off => ("Off", "Vypnuté"),
    };
    match lang {
        Lang::En => en,
        Lang::Sk => sk,
    }
}

/// The text of a key with `{0}`, `{1}`, ... replaced by the arguments.
pub fn fmt(lang: Lang, key: T, args: &[&str]) -> String {
    let mut s = text(lang, key).to_string();
    for (i, a) in args.iter().enumerate() {
        s = s.replace(&format!("{{{i}}}"), a);
    }
    s
}

/// "57%" in English, "57 %" in Slovak.
pub fn percent(lang: Lang, v: i32) -> String {
    match lang {
        Lang::En => format!("{v}%"),
        Lang::Sk => format!("{v} %"),
    }
}

/// Language from a Windows language id: primary language 0x1B is Slovak, anything else English.
pub fn lang_from_langid(id: u16) -> Lang {
    if id & 0x3FF == 0x1B {
        Lang::Sk
    } else {
        Lang::En
    }
}

/// Language of the Windows user interface.
pub fn system_lang() -> Lang {
    lang_from_langid(unsafe { crate::ffi::GetUserDefaultUILanguage() })
}

/// The `language` setting ("auto", "en", "sk"; anything else = auto) to a language.
pub fn resolve(setting: &str) -> Lang {
    match setting {
        "en" => Lang::En,
        "sk" => Lang::Sk,
        _ => system_lang(),
    }
}

/// Position name for the window: "left 2" or "Left 2" becomes "Left 2" or "Ľavý 2".
pub fn position_label(lang: Lang, position: &str) -> String {
    let (word, number) = position.split_once(' ').unwrap_or((position, ""));
    let key = match word.to_ascii_lowercase().as_str() {
        "main" => T::PosMain,
        "left" => T::PosLeft,
        "right" => T::PosRight,
        "top" => T::PosTop,
        "bottom" => T::PosBottom,
        _ => return position.to_string(),
    };
    let w = text(lang, key);
    if number.is_empty() {
        w.to_string()
    } else {
        format!("{w} {number}")
    }
}

/// "morning at 7:00 to 57/66/76%" (values in monitor order); without any value "morning at 7:00 back".
pub fn morning_text(lang: Lang, morning_min: i32, values: &[Option<i32>]) -> String {
    let t = time_text(morning_min);
    if values.iter().all(|v| v.is_none()) {
        return fmt(lang, T::MorningBack, &[&t]);
    }
    let h: Vec<String> = values.iter().map(|v| v.map(|x| x.to_string()).unwrap_or_else(|| "?".into())).collect();
    fmt(lang, T::MorningTo, &[&t, &percent(lang, 0).replacen('0', &h.join("/"), 1)])
}

/// The shorter morning text for a narrow font (Slovak drops the "o" before the time).
pub fn morning_short(lang: Lang, text: &str) -> String {
    match lang {
        Lang::Sk => text.replacen("ráno o ", "ráno ", 1),
        Lang::En => text.replacen("morning at ", "morning ", 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placeholders(s: &str) -> Vec<usize> {
        (0..4).filter(|i| s.contains(&format!("{{{i}}}"))).collect()
    }

    #[test]
    fn every_text_is_filled_and_matches() {
        for k in ALL {
            let (en, sk) = (text(Lang::En, k), text(Lang::Sk, k));
            assert!(!en.trim().is_empty() && !sk.trim().is_empty(), "{k:?}");
            // English has no diacritics; only the name of the Slovak language is written in Slovak
            assert!(k == T::LangSk || en.chars().all(|c| c.is_ascii() || c == '±'), "English without diacritics: {k:?} {en}");
            assert_eq!(placeholders(en), placeholders(sk), "{k:?}");
            assert!(!en.contains('\u{2013}') && !en.contains('\u{2014}') && !sk.contains('\u{2013}') && !sk.contains('\u{2014}'), "{k:?}");
        }
        // the language names stay in their own language
        assert_eq!(text(Lang::En, T::LangSk), "Slovenčina");
    }

    #[test]
    fn all_lists_every_key_once() {
        for (i, a) in ALL.iter().enumerate() {
            assert!(!ALL[i + 1..].contains(a), "{a:?} twice");
        }
    }

    #[test]
    fn langid() {
        assert_eq!(lang_from_langid(0x041B), Lang::Sk);
        assert_eq!(lang_from_langid(0x0409), Lang::En);
        assert_eq!(lang_from_langid(0x0405), Lang::En, "Czech falls back to English");
        assert_eq!(lang_from_langid(0x0407), Lang::En);
        assert_eq!(resolve("sk"), Lang::Sk);
        assert_eq!(resolve("en"), Lang::En);
    }

    #[test]
    fn numbers_and_positions() {
        assert_eq!(percent(Lang::En, 57), "57%");
        assert_eq!(percent(Lang::Sk, 57), "57 %");
        assert_eq!(fmt(Lang::En, T::OsdNight, &[&percent(Lang::En, 50)]), "Night light 50%");
        assert_eq!(text(Lang::Sk, T::NightWindows), "Sila Nočného osvetlenia Windows");
        // Windows calls it Nočné osvetlenie: never "Nočné svetlo" in Slovak
        assert!(
            ALL.iter().all(|&k| !text(Lang::Sk, k).to_lowercase().contains("nočné svetl") && !text(Lang::Sk, k).to_lowercase().contains("nočného svetl")),
            "only Nočné osvetlenie"
        );
        assert_eq!(position_label(Lang::Sk, "left 2"), "Ľavý 2");
        assert_eq!(position_label(Lang::En, "Main"), "Main");
        assert_eq!(position_label(Lang::Sk, "Bottom"), "Dolný");
    }

    #[test]
    fn morning_texts() {
        assert_eq!(morning_text(Lang::Sk, 420, &[Some(57), Some(66), Some(76)]), "ráno o 7:00 na 57/66/76 %");
        assert_eq!(morning_text(Lang::En, 420, &[Some(57), Some(66), Some(76)]), "morning at 7:00 to 57/66/76%");
        assert_eq!(morning_text(Lang::Sk, 390, &[Some(57), None]), "ráno o 6:30 na 57/? %");
        assert_eq!(morning_text(Lang::En, 420, &[None, None]), "morning at 7:00 back");
        assert_eq!(morning_text(Lang::Sk, 420, &[]), "ráno o 7:00 späť");
        assert_eq!(morning_short(Lang::Sk, "ráno o 7:00 späť"), "ráno 7:00 späť");
        assert_eq!(
            fmt(Lang::En, T::EveningPlan, &["20:30", &percent(Lang::En, 30), &morning_text(Lang::En, 420, &[])]),
            "from 20:30 to 30%, morning at 7:00 back"
        );
    }
}
