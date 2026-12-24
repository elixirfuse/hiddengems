//! The languages for translations and answers.

/// A language to translate into or to answer in. Only known ones exist, because a mistyped
/// code would end in a saved translation that nobody can read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Language {
    code: String,
    name: &'static str,
}

impl Language {
    /// From a code, with or without a region (`de`, `pt-BR`), or an English name (`German`).
    pub fn new(text: &str) -> Option<Self> {
        let text = text.trim();
        let (primary, rest) = match text.split_once(['-', '_']) {
            Some((primary, rest)) => (primary, Some(rest)),
            None => (text, None),
        };
        let by_code = LANGUAGES
            .iter()
            .find(|(code, _)| code.eq_ignore_ascii_case(primary));
        if let Some((code, name)) = by_code {
            let mut code = (*code).to_owned();
            for part in rest.into_iter().flat_map(|rest| rest.split(['-', '_'])) {
                code.push('-');
                code.push_str(&subtag(part)?);
            }
            return Some(Self { code, name });
        }
        LANGUAGES
            .iter()
            .find(|(_, name)| name.eq_ignore_ascii_case(text))
            .map(|(code, name)| Self {
                code: (*code).to_owned(),
                name,
            })
    }

    /// BCP-47, such as `de` or `pt-BR`.
    pub fn code(&self) -> &str {
        &self.code
    }

    /// Whether both are one language, whatever the region or script.
    pub(super) fn is_same(&self, other: &Self) -> bool {
        self.name == other.name
    }

    /// In English, without the region.
    pub fn name(&self) -> &'static str {
        self.name
    }
}

/// For a prompt: `German (de)`.
impl std::fmt::Display for Language {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.name, self.code)
    }
}

/// A region (`BR`, `419`) or script (`Hant`) in its usual spelling, so that `pt-br` and
/// `pt-BR` are one saved translation.
fn subtag(part: &str) -> Option<String> {
    let letters = part.bytes().all(|byte| byte.is_ascii_alphabetic());
    match part.len() {
        2 if letters => Some(part.to_ascii_uppercase()),
        3 if part.bytes().all(|byte| byte.is_ascii_digit()) => Some(part.to_owned()),
        4 if letters => Some(part[..1].to_ascii_uppercase() + &part[1..].to_ascii_lowercase()),
        _ => None,
    }
}

const LANGUAGES: &[(&str, &str)] = &[
    ("af", "Afrikaans"),
    ("am", "Amharic"),
    ("ar", "Arabic"),
    ("az", "Azerbaijani"),
    ("be", "Belarusian"),
    ("bg", "Bulgarian"),
    ("bn", "Bengali"),
    ("bs", "Bosnian"),
    ("ca", "Catalan"),
    ("cs", "Czech"),
    ("cy", "Welsh"),
    ("da", "Danish"),
    ("de", "German"),
    ("el", "Greek"),
    ("en", "English"),
    ("es", "Spanish"),
    ("et", "Estonian"),
    ("eu", "Basque"),
    ("fa", "Persian"),
    ("fi", "Finnish"),
    ("fr", "French"),
    ("ga", "Irish"),
    ("gl", "Galician"),
    ("gu", "Gujarati"),
    ("he", "Hebrew"),
    ("hi", "Hindi"),
    ("hr", "Croatian"),
    ("hu", "Hungarian"),
    ("hy", "Armenian"),
    ("id", "Indonesian"),
    ("is", "Icelandic"),
    ("it", "Italian"),
    ("ja", "Japanese"),
    ("ka", "Georgian"),
    ("kk", "Kazakh"),
    ("km", "Khmer"),
    ("kn", "Kannada"),
    ("ko", "Korean"),
    ("lt", "Lithuanian"),
    ("lv", "Latvian"),
    ("mk", "Macedonian"),
    ("ml", "Malayalam"),
    ("mn", "Mongolian"),
    ("mr", "Marathi"),
    ("ms", "Malay"),
    ("my", "Burmese"),
    ("ne", "Nepali"),
    ("nl", "Dutch"),
    ("no", "Norwegian"),
    ("pa", "Punjabi"),
    ("pl", "Polish"),
    ("pt", "Portuguese"),
    ("ro", "Romanian"),
    ("ru", "Russian"),
    ("si", "Sinhala"),
    ("sk", "Slovak"),
    ("sl", "Slovenian"),
    ("sq", "Albanian"),
    ("sr", "Serbian"),
    ("sv", "Swedish"),
    ("sw", "Swahili"),
    ("ta", "Tamil"),
    ("te", "Telugu"),
    ("th", "Thai"),
    ("tl", "Tagalog"),
    ("tr", "Turkish"),
    ("uk", "Ukrainian"),
    ("ur", "Urdu"),
    ("uz", "Uzbek"),
    ("vi", "Vietnamese"),
    ("zh", "Chinese"),
    ("zu", "Zulu"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_language_has_one_code_however_it_is_written() {
        for (text, code, name) in [
            ("de", "de", "German"),
            (" German ", "de", "German"),
            ("pt_br", "pt-BR", "Portuguese"),
            ("ZH-hant-tw", "zh-Hant-TW", "Chinese"),
            ("es-419", "es-419", "Spanish"),
        ] {
            let language = Language::new(text).unwrap();
            assert_eq!((language.code(), language.name()), (code, name), "{text}");
            assert_eq!(language.to_string(), format!("{name} ({code})"));
        }
        for text in ["", "xx", "ge", "Klingon", "en-", "en-U", "en-€", "de fr"] {
            assert_eq!(Language::new(text), None, "{text}");
        }
    }
}
