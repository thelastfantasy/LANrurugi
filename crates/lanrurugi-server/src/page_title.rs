//! The edit page's tab title, written into the HTML the way the frontend would set it, so the tab
//! does not change a moment after the page opens. The frontend's wording is `edit.editing1` in the
//! interface language; the language is picked by the frontend's own rules (the `language` setting,
//! else the browser's languages as i18next matches them), and a test keeps the table below in step
//! with the locale files.

/// The interface languages, in the frontend's `SUPPORTED_LANGUAGES` order.
const SUPPORTED: [&str; 14] = [
    "en", "ja", "zh", "zh_Hant", "ko", "fr", "de", "es", "it", "pt", "vi", "id", "nb_NO", "as",
];

/// `edit.editing1` per language; one without it falls back to English, as i18next does.
const EDITING: [(&str, &str); 12] = [
    ("en", "Editing %1"),
    ("ja", "%1 を編集"),
    ("zh", "编辑 %1"),
    ("zh_Hant", "正在編輯 %1"),
    ("ko", "%1 편집 중"),
    ("fr", "Modification de %1"),
    ("de", "Bearbeitung von %1"),
    ("es", "Editando %1"),
    ("pt", "Editando %1"),
    ("vi", "Đang sửa %1"),
    ("id", "Menyunting %1"),
    ("nb_NO", "Redigerer %1"),
];

/// The language the interface will show: the first supported code of an explicit setting, else the
/// browser language i18next would accept, else English.
pub(crate) fn interface_language(
    setting: Option<&str>,
    accept_language: Option<&str>,
) -> &'static str {
    let supported = |code: &str| SUPPORTED.iter().copied().find(|s| *s == code);
    if let Some(setting) = setting.filter(|s| !s.trim().is_empty() && s.trim() != "auto") {
        // An explicit list with nothing shipped leaves the detected language in place, as the
        // frontend does.
        if let Some(code) = setting.split(',').find_map(|c| supported(c.trim())) {
            return code;
        }
    }
    // i18next tries every browser language exactly before trying any by its language part.
    let tags = browser_languages(accept_language.unwrap_or_default());
    tags.iter()
        .find_map(|tag| supported(tag))
        .or_else(|| {
            tags.iter()
                .find_map(|tag| tag.split('-').next().and_then(supported))
        })
        .unwrap_or("en")
}

/// `Accept-Language` tags by preference (`q`), formatted as i18next formats `navigator` codes
/// (`zh-tw` → `zh-TW`).
fn browser_languages(header: &str) -> Vec<String> {
    let mut tags: Vec<(f32, usize, String)> = header
        .split(',')
        .enumerate()
        .filter_map(|(i, part)| {
            let mut pieces = part.split(';');
            let tag = pieces.next()?.trim();
            if tag.is_empty() || tag == "*" {
                return None;
            }
            let q = pieces
                .find_map(|p| p.trim().strip_prefix("q=")?.parse::<f32>().ok())
                .unwrap_or(1.0);
            let mut subtags = tag.split('-');
            let mut formatted = subtags.next()?.to_ascii_lowercase();
            for sub in subtags {
                formatted.push('-');
                formatted.push_str(&if sub.len() == 2 {
                    sub.to_ascii_uppercase()
                } else {
                    sub.to_string()
                });
            }
            Some((q, i, formatted))
        })
        .filter(|(q, _, _)| *q > 0.0)
        .collect();
    tags.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    tags.into_iter().map(|(_, _, tag)| tag).collect()
}

/// The edit page's page name for `title` in `language`.
pub(crate) fn editing(language: &str, title: &str) -> String {
    let pattern = EDITING
        .iter()
        .find(|(code, _)| *code == language)
        .or_else(|| EDITING.iter().find(|(code, _)| *code == "en"))
        .map_or("%1", |(_, pattern)| pattern);
    pattern.replace("%1", title)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_matches_the_locale_files() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/frontend/src/i18n/locales");
        for code in SUPPORTED {
            let raw = std::fs::read_to_string(dir.join(format!("{code}.json"))).unwrap();
            let locale: serde_json::Value = serde_json::from_str(&raw).unwrap();
            let expected = locale["edit.editing1"].as_str();
            let ours = EDITING.iter().find(|(c, _)| *c == code).map(|(_, p)| *p);
            assert_eq!(ours, expected, "edit.editing1 for {code}");
        }
    }

    #[test]
    fn picks_the_language_the_frontend_would() {
        assert_eq!(interface_language(Some("ja,en"), Some("zh-CN")), "ja");
        assert_eq!(
            interface_language(Some("auto"), Some("zh-TW,zh;q=0.9")),
            "zh"
        );
        assert_eq!(interface_language(None, Some("fr;q=0.5, ko")), "ko");
        assert_eq!(interface_language(Some("xx"), Some("nb-NO, de")), "de");
        assert_eq!(interface_language(None, Some("zh-TW, ja")), "ja");
        assert_eq!(interface_language(None, None), "en");
        assert_eq!(editing("it", "T"), "Editing T");
        assert_eq!(editing("zh", "T"), "编辑 T");
    }
}
