//! How the caller behaved on a call: 1-5 stars, flagging abusive leads.
//!
//! The extraction AI rates the call; a word list makes sure vulgar or
//! abusive language (English, Hindi, Kannada, Tamil, Telugu, in English
//! letters or the language's own script) always ends at 1 or 2 stars,
//! whatever the AI said.

/// Stars at or below which a lead is flagged.
pub const FLAG_AT: u8 = 2;

/// The rating rules given to the extraction AI.
pub const RUBRIC: &str = "caller_rating: how the CALLER (not the agent) behaved, 1-5: \
1 = used vulgar or abusive language and gave no useful details; \
2 = used vulgar or abusive language but still gave the details asked for; \
3 = rude, irritated or wasting time, without vulgar words, and gave few details; \
4 = annoyed or impatient but answered the questions; \
5 = polite and smooth. \
caller_rating_reason: one short English sentence on why (quote no vulgar words).";

/// Whole words that are vulgar or abusive.
const WORDS: &[&str] = &[
    // English
    "fuck",
    "fucks",
    "fucked",
    "fucking",
    "fucker",
    "fuckers",
    "motherfucker",
    "shit",
    "bullshit",
    "bitch",
    "bitches",
    "bastard",
    "asshole",
    "arsehole",
    "dick",
    "dickhead",
    "cunt",
    "slut",
    "whore",
    "wanker",
    "jackass",
    "dumbass",
    // Hindi / Urdu (romanised)
    "chutiya",
    "chutiye",
    "chutia",
    "madarchod",
    "maderchod",
    "behenchod",
    "bhenchod",
    "bhanchod",
    "bhosdike",
    "bhosdi",
    "bhosda",
    "gaand",
    "gand",
    "gandu",
    "lund",
    "lauda",
    "lavda",
    "lawda",
    "lavde",
    "lawde",
    "randi",
    "harami",
    "haramkhor",
    "haraamzaade",
    "haramzade",
    "jhaatu",
    "kamina",
    "kamine",
    "kutiya",
    "chodu",
    // Kannada (romanised)
    "sule",
    "soole",
    "sulemaga",
    "soolemaga",
    "bolimaga",
    "bolimagane",
    "thika",
    "ninamman",
    "ninamma",
    "bewarsi",
    "bevarsi",
    // Tamil (romanised)
    "thevidiya",
    "thevdiya",
    "thevidiyaa",
    "otha",
    "ommala",
    "punda",
    "pundai",
    "sunni",
    "baadu",
    "poolu",
    "oombu",
    // Telugu (romanised)
    "dengu",
    "lanja",
    "puku",
    "modda",
    "lanjakoduka",
    // Devanagari
    "चूतिया",
    "चुतिया",
    "मादरचोद",
    "भेनचोद",
    "बहनचोद",
    "भोसड़ी",
    "भोसडी",
    "भोसड़ीके",
    "गांडू",
    "गांड",
    "रंडी",
    "हरामी",
    "हरामखोर",
    "लौड़ा",
    "लोडा",
    "कमीना",
    "कुतिया",
    // Kannada script
    "ಸೂಳೆ",
    "ಸೂಳೆಮಗ",
    "ಬೋಳಿಮಗ",
    "ಬೋಳಿಮಗನೆ",
    "ತಿಕ",
    "ಬೇವರ್ಸಿ",
    // Tamil script
    "தேவடியா",
    "தேவிடியா",
    "ஓத்தா",
    "புண்ட",
    "புண்டை",
    "சுன்னி",
    "ஓம்மாள",
    // Telugu script
    "దెంగు",
    "లంజ",
    "పూకు",
    "మొడ్డ",
];

/// Starts of words that are always abusive ("fuckin", "chutiyapa").
const STEMS: &[&str] = &[
    "fuck", "motherf", "chutiy", "madarch", "behench", "bhench", "bhosd",
];

/// Two-word abuse ("nin amman", "boli maga").
const PHRASES: &[&str] = &[
    "nin amman",
    "nin ammun",
    "boli maga",
    "sule maga",
    "soole maga",
    "teri maa ki",
    "maa ki aankh",
];

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !(c.is_alphanumeric() || is_mark(c)))
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Indic vowel signs and viramas: part of a word, not separators.
fn is_mark(c: char) -> bool {
    matches!(c as u32, 0x0900..=0x0DFF) && !c.is_alphanumeric()
}

/// The vulgar or abusive words in `text` (each once, as found).
pub fn abusive_terms(text: &str) -> Vec<String> {
    let ws = words(text);
    let mut found: Vec<String> = Vec::new();
    let mut add = |w: &str| {
        if !found.iter().any(|f| f == w) {
            found.push(w.to_owned());
        }
    };
    for w in &ws {
        if WORDS.contains(&w.as_str()) || STEMS.iter().any(|s| w.starts_with(s)) {
            add(w);
        }
    }
    let joined = format!(" {} ", ws.join(" "));
    for p in PHRASES {
        if joined.contains(&format!(" {p} ")) {
            add(p);
        }
    }
    found
}

/// The final stars: the AI's rating, kept at 1-2 when the caller was
/// abusive (2 if they still gave details), and above 2 only without abuse.
pub fn final_rating(ai: Option<u8>, abusive: bool, gave_details: bool) -> Option<u8> {
    let ai = ai.filter(|r| (1..=5).contains(r));
    if abusive {
        return Some(match ai {
            Some(1) => 1,
            Some(2) => 2,
            _ if gave_details => 2,
            _ => 1,
        });
    }
    // 1-2 stars mean vulgar or abusive words. With no word list hit the AI
    // is guessing from tone: a curt "No." was flagged abusive on 2026-12-01.
    // Calls are English, Hindi or Kannada, which the list covers, so the
    // lowest such a caller gets is 3 (rude, without vulgar words).
    ai.map(|r| r.max(3))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abusive_words_are_found_in_any_script() {
        assert_eq!(abusive_terms("What the fuck, stop calling."), ["fuck"]);
        assert_eq!(abusive_terms("Chutiya mat bana, 50 log hain"), ["chutiya"]);
        assert_eq!(abusive_terms("nin amman, no party"), ["nin amman"]);
        assert_eq!(abusive_terms("ಸೂಳೆಮಗ ಫೋನ್ ಇಡು"), ["ಸೂಳೆಮಗ"]);
        assert_eq!(abusive_terms("तू हरामी है"), ["हरामी"]);
        assert_eq!(abusive_terms("Fuckin hell"), ["fuckin"]);
        // Ordinary words that only look close.
        for clean in [
            "Dickens",
            "Scunthorpe",
            "Sulekha Hall",
            "Gandhinagar",
            "shitake",
            "Bangalore, 100 guests",
        ] {
            assert!(abusive_terms(clean).is_empty(), "{clean}");
        }
    }

    #[test]
    fn abuse_caps_the_rating() {
        assert_eq!(final_rating(Some(5), true, true), Some(2));
        assert_eq!(final_rating(Some(4), true, false), Some(1));
        assert_eq!(final_rating(Some(1), true, true), Some(1));
        assert_eq!(final_rating(None, true, false), Some(1));
        assert_eq!(final_rating(Some(4), false, true), Some(4));
        assert_eq!(final_rating(Some(9), false, true), None);
        assert_eq!(final_rating(None, false, true), None);
        assert_eq!(final_rating(Some(2), false, true), Some(3));
        assert_eq!(final_rating(Some(1), false, false), Some(3));
    }
}
