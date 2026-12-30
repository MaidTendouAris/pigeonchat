//! Only UI keys and service diagnostics are localized. Names, posts, captions,
//! channel descriptions and other user data never go through the catalog.
use pigeon_client::Language;
use std::{collections::HashMap, sync::LazyLock};
thread_local! {static ENGLISH:std::cell::Cell<bool>=const {std::cell::Cell::new(false)};}
const CATALOG: &str = include_str!("english.tsv");
static EN: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
    CATALOG
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .collect()
});

pub fn english() -> bool {
    ENGLISH.get()
}
pub fn tr(key: &'static str) -> &'static str {
    if english() {
        EN.get(key).copied().unwrap_or(key)
    } else {
        key
    }
}
pub fn system(message: &str) -> String {
    if !english() || message.is_ascii() {
        return message.into();
    }
    if let Some(en) = EN.get(message) {
        return (*en).into();
    }
    // Multi-argument service diagnostics have fixed separators. Keep server addresses,
    // OS errors and numeric limits unchanged.
    for template in [
        // Older servers still send this release-specific rejection.
        "版本不匹配，请使用前两位版本匹配服务端 {} 的客户端（协议 v{}）或联系服主。",
        "协议版本不匹配。服务端需要协议 v{}，客户端使用协议 v{}。",
        "文本长度须为 {min}–{max} 字",
        "无法解析服务器地址 {address}：{e}",
        "无法连接 {address}。请检查服务器是否运行及 UDP 端口是否可达。{last}",
        "{label}流中断，正在尝试恢复：{error}",
    ] {
        let Some((prefix, sep, end)) = two_fields(template) else {
            continue;
        };
        if let Some((one, two)) = message
            .strip_prefix(prefix)
            .and_then(|s| s.strip_suffix(end))
            .and_then(|s| s.split_once(sep))
            && let Some((start, middle, tail)) = two_fields(tr(template))
        {
            let first = if prefix.is_empty() {
                EN.get(one).copied().unwrap_or(one)
            } else {
                one
            };
            return format!("{start}{first}{middle}{two}{tail}");
        }
    }
    // Diagnostic templates have fixed literal separators and preserve arguments in order.
    for (template, en) in EN.iter() {
        let Some((prefix, rest)) = template.split_once('{') else {
            continue;
        };
        if prefix.is_empty() || !message.starts_with(prefix) {
            continue;
        }
        let Some((_, suffix)) = rest.split_once('}') else {
            continue;
        };
        if suffix.contains('{') {
            continue;
        }
        if let Some(value) = message[prefix.len()..].strip_suffix(suffix)
            && let Some((start, tail)) = en.split_once('{')
            && let Some((_, end)) = tail.split_once('}')
        {
            return format!("{start}{value}{end}");
        }
    }
    message.into()
}

fn two_fields(template: &str) -> Option<(&str, &str, &str)> {
    let (prefix, rest) = template.split_once('{')?;
    let (sep, rest) = rest.split_once('}')?.1.split_once('{')?;
    Some((prefix, sep, rest.split_once('}')?.1))
}

#[cfg(windows)]
fn simplified() -> bool {
    // SAFETY: reads the current user's UI language identifier. No parameters.
    matches!(
        unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() },
        0x0804 | 0x1004 | 0x0004
    )
}
#[cfg(not(windows))]
fn simplified() -> bool {
    let tag = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .find_map(|k| std::env::var(k).ok().filter(|s| !s.is_empty()))
        .unwrap_or_default()
        .to_ascii_lowercase()
        .replace('_', "-");
    matches!(
        tag.split('.').next(),
        Some("zh" | "zh-cn" | "zh-sg" | "zh-hans")
    ) || tag.starts_with("zh-hans-")
}
fn resolve(language: Language, system_is_simplified: bool) -> bool {
    match language {
        Language::System => !system_is_simplified,
        Language::English => true,
        Language::SimplifiedChinese => false,
    }
}
pub fn apply(language: Language) {
    let en = resolve(language, simplified());
    ENGLISH.set(en);
    gpui_kit::component::set_locale(if en { "en" } else { "zh-CN" });
}

macro_rules! localized {
    ($zh:literal, $en:literal $(,$value:expr)* $(,)?)=>{{
        if $crate::i18n::english(){format!($en $(,$value)*)}else{format!($zh $(,$value)*)}
    }}
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn literal_ui_keys_have_english_translations() {
        let mut folders = vec![std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
        let mut missing = std::collections::BTreeSet::new();
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                    continue;
                }
                if path.extension().is_none_or(|e| e != "rs") {
                    continue;
                }
                let source = std::fs::read_to_string(&path).unwrap();
                for call in source.split("tr(").skip(1) {
                    if let Some(start) = call.trim_start().strip_prefix('"')
                        && let Some((key, _)) = start.split_once('"')
                        && key.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
                        && !EN.contains_key(key)
                    {
                        missing.insert(format!("{} · {key}", path.display()));
                    }
                }
            }
        }
        assert!(missing.is_empty(), "{missing:?}");
    }

    #[test]
    fn language_resolution_and_catalog() {
        assert!(resolve(Language::System, false));
        assert!(!resolve(Language::System, true));
        assert!(!resolve(Language::SimplifiedChinese, false));
        assert!(resolve(Language::English, true));
        assert_eq!(EN.len(), CATALOG.lines().count());
        assert_eq!(EN["消息中心"], "Notifications");
        ENGLISH.set(true);
        assert_eq!(
            system("文本长度须为 1–2000 字"),
            "Length must be 1–2000 characters"
        );
        assert_eq!(
            system("麦克风流中断，正在尝试恢复：offline"),
            "Microphone interrupted. Recovering · offline"
        );
        assert_eq!(
            system("无法解析服务器地址 chat.example：timeout"),
            "Cannot resolve chat.example · timeout"
        );
        assert_eq!(
            system("协议版本不匹配。服务端需要协议 v4，客户端使用协议 v3。"),
            "Protocol mismatch. The server requires protocol v4, but the client uses v3."
        );
        ENGLISH.set(false);
        assert!(EN.iter().all(|(key, val)| !key.is_empty()
            && !val.is_empty()
            && !val.contains('\t')
            && key.matches('{').count() == val.matches('{').count()));
    }
}
