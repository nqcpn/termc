//! Application internationalization (`rust-i18n` v3, YAML Scheme B).
//!
//! Locale files live under `locales/` (`en.yml` and `zh-CN.yml`) with
//! `_version: 1`, 2-space nested mappings, double-quoted string values, and
//! `%{var}` placeholders.
//!
//! Modules should import [`crate::i18n::t`] instead of calling `rust_i18n::t!`
//! directly: in production builds it re-exports `rust_i18n::t!`, and in unit
//! tests it reads a thread-local locale so parallel tests switching between
//! English and Simplified Chinese cannot race on `rust_i18n`'s global state.

use serde::{Deserialize, Serialize};

/// User-selectable language preference persisted in `settings.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LanguagePreference {
    /// Follow the operating system display language.
    #[default]
    #[serde(rename = "auto")]
    Auto,
    /// Force English (`en`).
    #[serde(rename = "en")]
    En,
    /// Force Simplified Chinese (`zh-CN`).
    #[serde(rename = "zh-CN")]
    ZhCn,
}

impl LanguagePreference {
    pub const ALL: &'static [Self] = &[Self::Auto, Self::En, Self::ZhCn];

    /// Resolve this preference to a concrete supported locale.
    pub fn resolve(self) -> ResolvedLocale {
        match self {
            Self::Auto => detect_system_locale(),
            Self::En => ResolvedLocale::En,
            Self::ZhCn => ResolvedLocale::ZhCn,
        }
    }
}

/// Concrete locale supported by Termc's translation bundles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedLocale {
    En,
    ZhCn,
}

impl ResolvedLocale {
    /// Return the BCP 47 locale tag matching `locales/<tag>.yml`.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::En => "en",
            Self::ZhCn => "zh-CN",
        }
    }

    /// Parse a locale or POSIX language tag into a supported locale.
    ///
    /// Any Chinese tag (`zh`, `zh-CN`, `zh_TW.UTF-8`, etc.) maps to
    /// [`Self::ZhCn`]; everything else falls back to [`Self::En`].
    pub fn from_code(code: &str) -> Self {
        let trimmed = code.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower == "zh" || lower.starts_with("zh-") || lower.starts_with("zh_") {
            Self::ZhCn
        } else {
            Self::En
        }
    }

    /// Map this locale to CPUI's built-in framework [`cpui::Locale`].
    pub fn to_cpui_locale(self) -> cpui::Locale {
        match self {
            Self::En => cpui::Locale::en(),
            Self::ZhCn => cpui::Locale::zh_cn(),
        }
    }
}

/// Map a Windows `LANGID` returned by `GetUserDefaultUILanguage` to a
/// [`ResolvedLocale`] using the primary language ID (`lang_id & 0x3ff`).
///
/// Primary language ID `0x04` (`LANG_CHINESE`) maps to [`ResolvedLocale::ZhCn`];
/// all other values fall back to [`ResolvedLocale::En`].
pub const fn resolve_lang_id(lang_id: u16) -> ResolvedLocale {
    if (lang_id & 0x3ff) == 0x04 {
        ResolvedLocale::ZhCn
    } else {
        ResolvedLocale::En
    }
}

/// Map a POSIX locale environment value (`LC_ALL` / `LC_MESSAGES` / `LANG`) to
/// a [`ResolvedLocale`].
#[cfg(any(not(windows), test))]
pub(crate) fn resolve_posix_locale(value: &str) -> ResolvedLocale {
    ResolvedLocale::from_code(value)
}

/// Detect the operating system display language.
///
/// Under `#[cfg(test)]`, always returns [`ResolvedLocale::En`] so existing
/// English UI tests stay deterministic regardless of the host OS language.
/// Tests that want Chinese must explicitly apply [`LanguagePreference::ZhCn`].
pub fn detect_system_locale() -> ResolvedLocale {
    #[cfg(test)]
    {
        ResolvedLocale::En
    }

    #[cfg(all(not(test), windows))]
    {
        // SAFETY: `GetUserDefaultUILanguage` takes no pointers and has no preconditions.
        let lang_id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
        resolve_lang_id(lang_id)
    }

    #[cfg(all(not(test), not(windows)))]
    {
        for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(value) = std::env::var(key)
                && !value.trim().is_empty()
            {
                return resolve_posix_locale(&value);
            }
        }
        ResolvedLocale::En
    }
}

#[cfg(test)]
thread_local! {
    static TEST_LOCALE: std::cell::Cell<ResolvedLocale> =
        const { std::cell::Cell::new(ResolvedLocale::En) };
}

/// Resolve `pref`, activate the resulting locale, and return it.
pub fn apply_locale(pref: LanguagePreference) -> ResolvedLocale {
    let resolved = pref.resolve();
    #[cfg(test)]
    TEST_LOCALE.with(|slot| slot.set(resolved));
    #[cfg(not(test))]
    rust_i18n::set_locale(resolved.as_str());
    resolved
}

/// Return the currently active locale.
pub fn current_locale() -> ResolvedLocale {
    #[cfg(test)]
    {
        TEST_LOCALE.with(std::cell::Cell::get)
    }
    #[cfg(not(test))]
    {
        ResolvedLocale::from_code(&rust_i18n::locale())
    }
}

/// Translation lookup macro mirroring `rust_i18n::t!`.
#[cfg(not(test))]
pub use rust_i18n::t;

/// Test-thread-isolated translation lookup macro mirroring `rust_i18n::t!`.
#[cfg(test)]
macro_rules! t {
    ($key:expr $(,)?) => {
        ::rust_i18n::t!($key, locale = $crate::i18n::current_locale().as_str())
    };
    ($key:expr, locale = $locale:expr $(, $($rest:tt)*)?) => {
        ::rust_i18n::t!($key, locale = $locale $(, $($rest)*)?)
    };
    ($key:expr, $($rest:tt)+) => {
        ::rust_i18n::t!($key, locale = $crate::i18n::current_locale().as_str(), $($rest)+)
    };
}

#[cfg(test)]
pub(crate) use t;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    fn parse_yaml_scalar(raw: &str, line_no: usize) -> Result<String, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(format!("line {line_no}: empty value"));
        }
        if let Some(rest) = trimmed.strip_prefix('"') {
            let mut out = String::new();
            let mut chars = rest.chars();
            let mut closed = false;
            while let Some(ch) = chars.next() {
                match ch {
                    '"' => {
                        let trailing = chars.as_str().trim();
                        if !trailing.is_empty() && !trailing.starts_with('#') {
                            return Err(format!(
                                "line {line_no}: unexpected trailing content after quoted string: {trailing}"
                            ));
                        }
                        closed = true;
                        break;
                    }
                    '\\' => match chars.next() {
                        Some('"') => out.push('"'),
                        Some('\\') => out.push('\\'),
                        Some('n') => out.push('\n'),
                        Some('r') => out.push('\r'),
                        Some('t') => out.push('\t'),
                        Some(other) => {
                            return Err(format!(
                                "line {line_no}: unsupported escape sequence '\\{other}'"
                            ));
                        }
                        None => return Err(format!("line {line_no}: dangling escape sequence")),
                    },
                    other => out.push(other),
                }
            }
            if !closed {
                return Err(format!("line {line_no}: unterminated double-quoted string"));
            }
            Ok(out)
        } else if let Some(rest) = trimmed.strip_prefix('\'') {
            let mut out = String::new();
            let mut chars = rest.chars().peekable();
            let mut closed = false;
            while let Some(ch) = chars.next() {
                if ch == '\'' {
                    if chars.peek() == Some(&'\'') {
                        chars.next();
                        out.push('\'');
                    } else {
                        let trailing = chars.collect::<String>();
                        let trailing = trailing.trim();
                        if !trailing.is_empty() && !trailing.starts_with('#') {
                            return Err(format!(
                                "line {line_no}: unexpected trailing content after single-quoted string: {trailing}"
                            ));
                        }
                        closed = true;
                        break;
                    }
                } else {
                    out.push(ch);
                }
            }
            if !closed {
                return Err(format!("line {line_no}: unterminated single-quoted string"));
            }
            Ok(out)
        } else {
            let without_comment = trimmed.split(" #").next().unwrap_or(trimmed).trim_end();
            Ok(without_comment.to_string())
        }
    }

    fn parse_scheme_b_yaml(source: &str, name: &str) -> BTreeMap<String, String> {
        let mut entries = BTreeMap::new();
        let mut stack: Vec<(usize, String)> = Vec::new();
        let mut saw_version_1 = false;

        for (idx, raw_line) in source.lines().enumerate() {
            let line_no = idx + 1;
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            if line.trim().is_empty() || line.trim_start().starts_with('#') {
                continue;
            }
            if line.starts_with('\t') || line.chars().take_while(|c| *c == ' ').count() % 2 != 0 {
                panic!("{name}:{line_no}: indentation must use multiples of 2 spaces");
            }
            let indent = line.bytes().take_while(|b| *b == b' ').count();
            if line[..indent].contains('\t') {
                panic!("{name}:{line_no}: tabs are not allowed for indentation");
            }
            let level = indent / 2;
            if level > stack.len() {
                panic!(
                    "{name}:{line_no}: unexpected indent level {level} (expected <= {})",
                    stack.len()
                );
            }
            stack.truncate(level);

            let content = &line[indent..];
            let Some((raw_key, raw_val)) = content.split_once(':') else {
                panic!("{name}:{line_no}: expected 'key: value' mapping entry");
            };
            let key = raw_key.trim();
            assert!(!key.is_empty(), "{name}:{line_no}: empty key");

            if level == 0 && key == "_version" {
                let version = raw_val.trim();
                assert_eq!(
                    version, "1",
                    "{name}:{line_no}: expected _version: 1 for Scheme B locale file, got {version:?}"
                );
                saw_version_1 = true;
                continue;
            }

            let val_trimmed = raw_val.trim();
            if val_trimmed.is_empty() || val_trimmed.starts_with('#') {
                stack.push((level, key.to_string()));
            } else {
                let mut full_key = String::new();
                for (_, segment) in &stack {
                    full_key.push_str(segment);
                    full_key.push('.');
                }
                full_key.push_str(key);

                let value = parse_yaml_scalar(raw_val, line_no)
                    .unwrap_or_else(|err| panic!("{name}: {err}"));
                assert!(
                    !value.trim().is_empty(),
                    "{name}:{line_no}: translation for '{full_key}' must not be empty"
                );
                assert!(
                    entries.insert(full_key.clone(), value).is_none(),
                    "{name}:{line_no}: duplicate key '{full_key}'"
                );
            }
        }

        assert!(saw_version_1, "{name}: missing top-level '_version: 1'");
        entries
    }

    fn extract_placeholders(value: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut rest = value;
        while let Some(start) = rest.find("%{") {
            let after_start = &rest[start + 2..];
            if let Some(end) = after_start.find('}') {
                let name = after_start[..end].trim();
                if !name.is_empty() {
                    out.insert(name.to_string());
                }
                rest = &after_start[end + 1..];
            } else {
                break;
            }
        }
        out
    }

    #[test]
    fn yaml_locale_files_have_full_key_parity_and_non_empty_values() {
        let en = parse_scheme_b_yaml(include_str!("../../locales/en.yml"), "locales/en.yml");
        let zh = parse_scheme_b_yaml(include_str!("../../locales/zh-CN.yml"), "locales/zh-CN.yml");

        let en_keys: BTreeSet<&String> = en.keys().collect();
        let zh_keys: BTreeSet<&String> = zh.keys().collect();

        let missing_in_zh: Vec<&str> = en_keys.difference(&zh_keys).map(|k| k.as_str()).collect();
        let extra_in_zh: Vec<&str> = zh_keys.difference(&en_keys).map(|k| k.as_str()).collect();

        assert!(
            missing_in_zh.is_empty(),
            "keys missing from locales/zh-CN.yml: {missing_in_zh:?}"
        );
        assert!(
            extra_in_zh.is_empty(),
            "extra keys in locales/zh-CN.yml not present in locales/en.yml: {extra_in_zh:?}"
        );

        for (key, en_val) in &en {
            let zh_val = &zh[key];
            assert!(!en_val.trim().is_empty(), "en key '{key}' is empty");
            assert!(!zh_val.trim().is_empty(), "zh-CN key '{key}' is empty");
            assert_eq!(
                extract_placeholders(en_val),
                extract_placeholders(zh_val),
                "placeholder mismatch for key '{key}': en={en_val:?} vs zh-CN={zh_val:?}"
            );
        }

        for prefix in [
            "common.",
            "settings.categories.",
            "settings.language.",
            "settings.appearance.",
        ] {
            assert!(
                en.keys().any(|k| k.starts_with(prefix)),
                "expected at least one key starting with '{prefix}'"
            );
        }

        let available = rust_i18n::available_locales!();
        assert!(
            available.contains(&"en"),
            "available locales: {available:?}"
        );
        assert!(
            available.contains(&"zh-CN"),
            "available locales: {available:?}"
        );
    }

    #[test]
    fn zh_cn_preserves_sftp_term_untranslated_everywhere() {
        let en = parse_scheme_b_yaml(include_str!("../../locales/en.yml"), "locales/en.yml");
        let zh = parse_scheme_b_yaml(include_str!("../../locales/zh-CN.yml"), "locales/zh-CN.yml");

        let mut sftp_key_count = 0usize;
        for (key, en_val) in &en {
            let zh_val = &zh[key];
            assert!(
                !zh_val.contains("文件传输") && !zh_val.contains("安全文件传输"),
                "zh-CN key '{key}' must not translate SFTP into Chinese: {zh_val:?}"
            );
            if en_val.to_ascii_uppercase().contains("SFTP") {
                sftp_key_count += 1;
                assert!(
                    zh_val.contains("SFTP"),
                    "zh-CN key '{key}' must keep 'SFTP' untranslated (en={en_val:?}, zh-CN={zh_val:?})"
                );
            }
        }
        assert!(
            sftp_key_count >= 18,
            "expected at least 18 SFTP keys in en.yml, found {sftp_key_count}"
        );
    }

    #[test]
    fn resolve_lang_id_maps_chinese_and_english_correctly() {
        assert_eq!(resolve_lang_id(0x0804), ResolvedLocale::ZhCn); // zh-CN
        assert_eq!(resolve_lang_id(0x0404), ResolvedLocale::ZhCn); // zh-TW
        assert_eq!(resolve_lang_id(0x0C04), ResolvedLocale::ZhCn); // zh-HK
        assert_eq!(resolve_lang_id(0x1004), ResolvedLocale::ZhCn); // zh-SG
        assert_eq!(resolve_lang_id(0x0409), ResolvedLocale::En); // en-US
        assert_eq!(resolve_lang_id(0x0809), ResolvedLocale::En); // en-GB
        assert_eq!(resolve_lang_id(0x0411), ResolvedLocale::En); // ja-JP
        assert_eq!(resolve_lang_id(0x0000), ResolvedLocale::En);
    }

    #[test]
    fn resolve_posix_locale_handles_zh_and_fallbacks() {
        assert_eq!(resolve_posix_locale("zh_CN.UTF-8"), ResolvedLocale::ZhCn);
        assert_eq!(resolve_posix_locale("zh-CN"), ResolvedLocale::ZhCn);
        assert_eq!(resolve_posix_locale("zh_TW.UTF-8"), ResolvedLocale::ZhCn);
        assert_eq!(resolve_posix_locale("zh"), ResolvedLocale::ZhCn);
        assert_eq!(resolve_posix_locale("en_US.UTF-8"), ResolvedLocale::En);
        assert_eq!(resolve_posix_locale("C"), ResolvedLocale::En);
        assert_eq!(resolve_posix_locale(""), ResolvedLocale::En);
    }

    #[test]
    fn detect_system_locale_returns_en_in_tests() {
        assert_eq!(detect_system_locale(), ResolvedLocale::En);
    }

    #[test]
    fn apply_locale_and_t_macro_switch_live_and_isolated() {
        let _reset = LocaleGuard;

        assert_eq!(apply_locale(LanguagePreference::Auto), ResolvedLocale::En);
        assert_eq!(current_locale(), ResolvedLocale::En);
        assert_eq!(t!("settings.categories.appearance"), "Appearance");
        assert_eq!(t!("common.done"), "Done");
        assert_eq!(t!("settings.appearance.tab_bar_mode"), "Tab bar mode");
        assert_eq!(current_locale().to_cpui_locale(), cpui::Locale::en());

        assert_eq!(apply_locale(LanguagePreference::ZhCn), ResolvedLocale::ZhCn);
        assert_eq!(current_locale(), ResolvedLocale::ZhCn);
        assert_eq!(t!("settings.categories.appearance"), "外观");
        assert_eq!(t!("common.done"), "完成");
        assert_eq!(t!("settings.appearance.tab_bar_mode"), "标签栏模式");
        assert_eq!(current_locale().to_cpui_locale(), cpui::Locale::zh_cn());

        assert_eq!(apply_locale(LanguagePreference::En), ResolvedLocale::En);
        assert_eq!(current_locale(), ResolvedLocale::En);
        assert_eq!(t!("settings.categories.appearance"), "Appearance");

        assert_eq!(apply_locale(LanguagePreference::Auto), ResolvedLocale::En);
    }

    struct LocaleGuard;

    impl Drop for LocaleGuard {
        fn drop(&mut self) {
            let _ = apply_locale(LanguagePreference::Auto);
        }
    }
}
