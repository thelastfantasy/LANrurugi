//! Names for files a person saves on their own computer: browser downloads and the entries of a
//! zip this program builds. Files the server writes itself are hash-named and need none of this.

/// Longest name produced, in UTF-8 bytes: filesystems stop at 255, and a browser or unzip tool
/// appends ` (1)` when the name is taken.
pub const MAX_FILENAME_BYTES: usize = 200;

/// A name every desktop system can save as given, so the result does not depend on how each
/// browser repairs a bad one: characters Windows refuses (and control characters) become `_`,
/// runs of spaces become one, spaces and dots at either end go, a Windows device name (`CON`,
/// `NUL`, …) gets a `_` in front, and a name too long for the filesystem is shortened (on a
/// character boundary, extension kept).
pub fn safe_filename(name: &str) -> String {
    let name = name.trim();
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, ext))
            if !stem.trim().is_empty()
                && (1..=10).contains(&ext.len())
                && ext.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            (stem, Some(ext))
        }
        _ => (name, None),
    };
    let mut cleaned = String::with_capacity(stem.len());
    for c in stem.chars() {
        // Whitespace first: a tab or newline is also a control character, but it reads as a space.
        let c = if c.is_ascii_whitespace() {
            ' '
        } else if c.is_control()
            || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        {
            '_'
        } else {
            c
        };
        if c == ' ' && cleaned.ends_with(' ') {
            continue;
        }
        cleaned.push(c);
    }
    let mut stem = cleaned.trim_matches([' ', '.']).to_string();
    let suffix = extension.map(|ext| format!(".{ext}")).unwrap_or_default();
    let budget = MAX_FILENAME_BYTES.saturating_sub(suffix.len());
    if stem.len() > budget {
        let mut cut = budget;
        while !stem.is_char_boundary(cut) {
            cut -= 1;
        }
        stem.truncate(cut);
        stem = stem.trim_end_matches([' ', '.']).to_string();
    }
    if stem.is_empty() {
        stem = "download".to_string();
    }
    const DEVICE_NAMES: &[&str] = &["CON", "PRN", "AUX", "NUL"];
    let base = stem
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let numbered = (base.starts_with("COM") || base.starts_with("LPT"))
        && base.len() == 4
        && base.as_bytes()[3].is_ascii_digit();
    if DEVICE_NAMES.contains(&base.as_str()) || numbered {
        stem.insert(0, '_');
    }
    format!("{stem}{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_names_are_made_saveable() {
        assert_eq!(
            safe_filename("(C86)  Fate/Stay Night  doujinshi.zip "),
            "(C86) Fate_Stay Night doujinshi.zip"
        );
        assert_eq!(
            safe_filename("a<b>c:d\"e|f?g*h\\i.cbz"),
            "a_b_c_d_e_f_g_h_i.cbz"
        );
        assert_eq!(safe_filename("tab\there\nnext.zip"), "tab here next.zip");
        assert_eq!(
            safe_filename("ends with dots... .zip"),
            "ends with dots.zip"
        );
        assert_eq!(safe_filename("CON.zip"), "_CON.zip");
        assert_eq!(safe_filename("lpt1.tar.zip"), "_lpt1.tar.zip");
        assert_eq!(safe_filename("COM10.zip"), "COM10.zip");
        assert_eq!(safe_filename("  /  .zip"), "_.zip");
        assert_eq!(safe_filename(""), "download");
        // A name with no real extension keeps its last dot-part as text.
        assert_eq!(safe_filename("v1.5 final"), "v1.5 final");
        // Full-width spaces and Japanese brackets are ordinary text.
        assert_eq!(
            safe_filename("[作者]　題名「上」.zip"),
            "[作者]　題名「上」.zip"
        );
    }

    #[test]
    fn a_long_name_is_cut_on_a_character_boundary_keeping_its_extension() {
        let title = "長".repeat(120); // 360 bytes
        let name = safe_filename(&format!("{title}.zip"));
        assert!(name.ends_with(".zip"), "{name}");
        assert!(name.len() <= MAX_FILENAME_BYTES, "{} bytes", name.len());
        assert!(name.trim_end_matches(".zip").chars().all(|c| c == '長'));
    }
}
