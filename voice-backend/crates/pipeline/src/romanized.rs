//! Spots an Indian language written in English letters ("kal subah free hai
//! kya"), which speech-to-text sometimes returns for code-mixed speech.
//! Models tend to answer such text in English, so the call switches to the
//! language before the reply (see `actor.rs`).
//!
//! The word lists hold common words of each language that are not English
//! words, so an English sentence scores zero.

/// Distinctive romanized words per language.
const WORDS: &[(&str, &[&str])] = &[
    (
        "hi-IN",
        &[
            "hai", "hain", "kya", "kyaa", "nahi", "nahin", "kal", "aaj", "parso", "aap", "aapka",
            "aapko", "mujhe", "mera", "meri", "mere", "haan", "haanji", "theek", "thik", "karo",
            "kar", "karna", "karenge", "kijiye", "dijiye", "baje", "subah", "shaam", "raat",
            "naam", "kaise", "kaisa", "accha", "acha", "achha", "bhi", "tha", "thi", "kaun", "kab",
            "kitne", "kitna", "chahiye", "abhi", "bolo", "batao", "bataiye", "sahi", "ji", "raha",
            "rahe", "rahi", "hoga", "gaya", "wala", "wali", "yeh", "woh", "aur", "lekin", "kyun",
            "kuch", "bahut", "matlab", "samay", "mein", "hum", "humko", "chalega",
        ],
    ),
    (
        "ta-IN",
        &[
            "naan",
            "enna",
            "venum",
            "vendam",
            "illa",
            "illai",
            "irukku",
            "irukka",
            "nalaiku",
            "naalaikku",
            "nalaikku",
            "inniku",
            "innaikku",
            "eppo",
            "enga",
            "sollunga",
            "pannunga",
            "panna",
            "aama",
            "aamaa",
            "ungal",
            "unga",
            "enakku",
            "theriyum",
            "theriyadhu",
            "mani",
            "kaalai",
            "saayangalam",
            "romba",
            "nandri",
            "vaanga",
            "varen",
            "varuven",
            "seringa",
            "paakalam",
            "mudiyuma",
            "mudiyum",
        ],
    ),
    (
        "te-IN",
        &[
            "nenu",
            "meeru",
            "emi",
            "enti",
            "kavali",
            "ledu",
            "undi",
            "unda",
            "repu",
            "ivvala",
            "eppudu",
            "ekkada",
            "cheppandi",
            "cheyandi",
            "chesi",
            "avunu",
            "naaku",
            "telusu",
            "teledu",
            "gantalu",
            "gantaki",
            "udayam",
            "sayantram",
            "chala",
            "dhanyavadalu",
            "randi",
            "vastanu",
            "alage",
            "sarenandi",
        ],
    ),
    (
        "kn-IN",
        &[
            "naanu",
            "neevu",
            "beku",
            "beda",
            "ide",
            "ideya",
            "naale",
            "ivattu",
            "yaavaga",
            "elli",
            "heli",
            "maadi",
            "haudu",
            "howdu",
            "nanage",
            "gottu",
            "gottilla",
            "gante",
            "ganteg",
            "beligge",
            "sanje",
            "tumba",
            "dhanyavaada",
            "banni",
            "bartini",
            "aagutta",
            "aitu",
            "aaytu",
            "nanna",
            "hesaru",
            "nimma",
            "artha",
            "agtilla",
            "aagtilla",
            "baralla",
            "barolla",
            "maataadi",
            "maatadi",
            "matadi",
            "maatadtiddira",
            "helttiddira",
            "heltiddira",
            "yaava",
            "saaku",
            "sakku",
            "ashte",
            "gottaytu",
            "bekagirodu",
            "kodsthivi",
        ],
    ),
];

/// Fewest matching words, and the share of all words that must match.
const MIN_HITS: usize = 2;
const MIN_SHARE: f32 = 0.3;

/// The language `text` is written in when it is an Indian language in
/// English letters; `None` for English, native script or unclear text.
pub fn romanized_language(text: &str) -> Option<&'static str> {
    let words: Vec<String> = text
        .split(|c: char| !c.is_ascii_alphabetic())
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    if words.is_empty() {
        return None;
    }
    let mut best: Option<(&'static str, usize)> = None;
    let mut tie = false;
    for (lang, list) in WORDS {
        let hits = words.iter().filter(|w| list.contains(&w.as_str())).count();
        match best {
            Some((_, b)) if hits == b => tie = true,
            Some((_, b)) if hits < b => {}
            _ => {
                best = Some((lang, hits));
                tie = false;
            }
        }
    }
    let (lang, hits) = best?;
    let share = hits as f32 / words.len() as f32;
    (!tie && hits >= MIN_HITS && share >= MIN_SHARE).then_some(lang)
}

/// Language names a caller may ask for, in English letters and in the
/// language's own script.
const LANGUAGE_NAMES: &[(&str, &[&str])] = &[
    ("ta-IN", &["tamil", "தமிழ்"]),
    ("te-IN", &["telugu", "తెలుగు"]),
    ("kn-IN", &["kannada", "canada", "ಕನ್ನಡ"]),
    ("hi-IN", &["hindi", "हिंदी", "हिन्दी"]),
    ("ml-IN", &["malayalam", "മലയാളം", "മലയാളത്ത"]),
    ("bn-IN", &["bengali", "bangla", "বাংলা"]),
    ("mr-IN", &["marathi", "मराठी"]),
    ("gu-IN", &["gujarati", "ગુજરાતી"]),
    ("pa-IN", &["punjabi", "ਪੰਜਾਬੀ"]),
    ("od-IN", &["odia", "oriya", "ଓଡ଼ିଆ"]),
    // English as each script writes it: speech-to-text pinned to Tamil
    // writes "talk in English" as "டாக் இன் இங்கிலீஷ்".
    (
        "en-IN",
        &[
            "english",
            "इंग्लिश",
            "इंगलिश",
            "अंग्रेजी",
            "अंग्रेज़ी",
            "ஆங்கிலம்",
            "இங்கிலீஷ்",
            "இங்கிலிஷ்",
            "ఇంగ్లీష్",
            "ఇంగ్లిష్",
            "ಇಂಗ್ಲಿಷ್",
            "ಇಂಗ್ಲೀಷ್",
            "ഇംഗ്ലീഷ്",
            "ഇംഗ്ലിഷ്",
            "ইংলিশ",
            "ইংরেজি",
            "ઇંગ્લિશ",
            "ઇંગ્લીશ",
            "ਇੰਗਲਿਸ਼",
        ],
    ),
];

/// Words that make a language name a request ("say it in Tamil", "Tamil
/// la pesunga", "Hindi mein bolo").
const ASK_WORDS: &[&str] = &[
    "talking",
    "speaking",
    "pesureenga",
    "pesuringa",
    "pesunga",
    "maataadi",
    "matadi",
    "maathadi",
    "maatanadi",
    "barolla",
    "baralla",
    "varadhu",
    "raadu",
    "in",
    "into",
    "speak",
    "talk",
    "repeat",
    "say",
    "tell",
    "explain",
    "continue",
    "switch",
    "change",
    "please",
    "can",
    "could",
    "la",
    "lo",
    "le",
    "mein",
    "me",
    "mai",
    "alli",
    "il",
    "pesunga",
    "pesu",
    "pesungo",
    "matladu",
    "matladandi",
    "maatadi",
    "bolo",
    "boliye",
    "baat",
    "karo",
    "sollunga",
];

/// English words that turn the next language name around ("I don't speak
/// Tamil"): they come before it.
const NOT_BEFORE: &[&str] = &[
    "dont", "don't", "not", "no", "never", "cant", "can't", "stop",
];

/// Words that turn the language just named around ("தமிழ்ல பேசாத", "Hindi
/// mat bolo", "ಇಂಗ್ಲಿಷ್ ಬರಲ್ಲ"): Indian languages put them after it.
const NOT_AFTER: &[&str] = &[
    "not",
    "no",
    "pesatha",
    "pesaadhe",
    "vendam",
    "venaam",
    "mat",
    "nahi",
    "nahin",
    "beda",
    "baralla",
    "barolla",
    "vaddu",
    "raadu",
    "venda",
    "nako",
    "பேசாத",
    "பேசாதே",
    "பேசாதீங்க",
    "வேண்டாம்",
    "வேணாம்",
    "தெரியாது",
    "मत",
    "नहीं",
    "नही",
    "नको",
    "नाही",
    "ಬೇಡ",
    "ಬರಲ್ಲ",
    "ಬರಲ್ಲಾ",
    "ಬರೋದಿಲ್ಲ",
    "ಗೊತ್ತಿಲ್ಲ",
    "వద్దు",
    "రాదు",
    "తెలీదు",
    "വേണ്ട",
    "അറിയില്ല",
    "না",
    "নয়",
    "નહીં",
    "ના",
    "ਨਹੀਂ",
];

/// Longest text read as a language request.
const REQUEST_MAX_WORDS: usize = 16;

/// The language the caller asks the agent to speak ("can you repeat this
/// in Tamil?", "தமிழ்ல பேசுங்க", "don't speak Tamil, talk in English"), so
/// the call switches before the reply instead of the model spending a tool
/// call (and a second request) on it. A language that is turned around
/// ("I don't know English") does not count; two languages asked for at
/// once are unclear.
pub fn requested_language(text: &str) -> Option<&'static str> {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower
        // Indian scripts (U+0900..U+0DFF) stay whole, viramas included.
        .split(|c: char| !(c.is_alphanumeric() || c == '\'' || matches!(c as u32, 0x0900..=0x0DFF)))
        .filter(|w| !w.is_empty())
        .collect();
    if words.is_empty() || words.len() > REQUEST_MAX_WORDS {
        return None;
    }
    let name_of = |w: &str| -> Option<(&'static str, bool)> {
        LANGUAGE_NAMES.iter().find_map(|(lang, names)| {
            names.iter().find_map(|n| {
                let hit = if n.is_ascii() {
                    // "Kannadalli", "Tamilla", "Hindime": the name with a suffix.
                    w == *n || (n.len() >= 5 && w.starts_with(n))
                } else {
                    w.starts_with(n)
                };
                hit.then_some((*lang, !n.is_ascii()))
            })
        })
    };
    let mut wanted: Vec<(&'static str, bool)> = Vec::new();
    for (i, w) in words.iter().enumerate() {
        let Some((lang, native)) = name_of(w) else {
            continue;
        };
        let before = words[i.saturating_sub(2)..i]
            .iter()
            .any(|b| NOT_BEFORE.contains(b));
        let after = words[i + 1..(i + 3).min(words.len())]
            .iter()
            .any(|a| NOT_AFTER.contains(a));
        if before || after {
            continue;
        }
        if !wanted.iter().any(|(l, _)| *l == lang) {
            wanted.push((lang, native));
        }
    }
    let [(lang, native)] = wanted.as_slice() else {
        return None;
    };
    // A native-script name is itself the request ("தமிழ்ல பேசுங்க");
    // an English one needs an asking word ("in Tamil", "Tamil la").
    (*native || words.len() <= 2 || words.iter().any(|w| ASK_WORDS.contains(w))).then_some(*lang)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_language_the_caller_asks_for_is_spotted() {
        for (t, l) in [
            ("Can you repeat this in Tamil?", "ta-IN"),
            ("Tamil la pesunga", "ta-IN"),
            ("தமிழ்ல பேசுங்க", "ta-IN"),
            ("Hindi mein bolo", "hi-IN"),
            ("Speak in Kannada please", "kn-IN"),
            ("Telugu", "te-IN"),
            ("English please", "en-IN"),
            (
                "En helttiddira nanage artha agtilla. Kannadalli maataadi.",
                "kn-IN",
            ),
            ("ಕನ್ನಡದಲ್ಲಿ ಮಾತಾಡಿ", "kn-IN"),
            // From a real call (2026-12-04): STT pinned to Tamil.
            ("இல்ல, தமிழ்ல பேசாத. டாக்கு இன் இங்கிலீஷ்.", "en-IN"),
            (
                "So it's an birthday party I guess. Hello, English pesureenga.",
                "en-IN",
            ),
            ("Don't speak Tamil, talk in English", "en-IN"),
            ("ನನಗೆ ಇಂಗ್ಲಿಷ್ ಬರಲ್ಲ, ಕನ್ನಡದಲ್ಲಿ ಮಾತಾಡಿ", "kn-IN"),
            ("Hindi mat bolo, English mein bolo", "en-IN"),
        ] {
            assert_eq!(requested_language(t), Some(l), "{t}");
        }
        for t in [
            "I don't speak Tamil",
            "My friend is Tamil and he is coming to the party with his family",
            "Hindi or Tamil?",
            "It's a birthday party",
        ] {
            assert_eq!(requested_language(t), None, "{t}");
        }
    }

    #[test]
    fn romanized_kannada_from_a_real_call_is_spotted() {
        assert_eq!(romanized_language("Nanna hesaru Vinay."), Some("kn-IN"));
        assert_eq!(
            romanized_language("En maatadtiddira nanage artha agtilla, nanage English baralla"),
            Some("kn-IN")
        );
    }

    #[test]
    fn romanized_indian_languages_are_spotted() {
        assert_eq!(
            romanized_language("haan ji, kal subah 11:30 baje free hai kya?"),
            Some("hi-IN")
        );
        assert_eq!(
            romanized_language("theek hai, book kar do, naam Rahul Sharma hai"),
            Some("hi-IN")
        );
        assert_eq!(romanized_language("haan sahi hai"), Some("hi-IN"));
        assert_eq!(
            romanized_language("nalaiku kaalai pathu mani ok va"),
            Some("ta-IN")
        );
        assert_eq!(
            romanized_language("repu udayam pade gantaki kavali"),
            Some("te-IN")
        );
        assert_eq!(
            romanized_language("naale sanje naalku gante aagutta"),
            Some("kn-IN")
        );
    }

    #[test]
    fn english_and_native_script_are_left_alone() {
        for t in [
            "Yes, tomorrow around 11 AM?",
            "My name is Lakshmi.",
            "Can you talk in Telugu?",
            "Okay so kal is fine",
            "नमस्ते",
            "",
        ] {
            assert_eq!(romanized_language(t), None, "{t}");
        }
    }
}
