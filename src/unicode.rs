//! Characters that show as nothing but change the text: the viewer makes
//! them visible, and keeps them out of what it hands to herdr.

use std::borrow::Cow;

/// A short name for a character that is invisible on screen but changes the
/// text: bidi controls (Trojan Source), zero-width spaces and joiners, the
/// byte order mark, invisible operators, tag characters, and fillers that
/// pass for blanks.
pub fn invisible_name(c: char) -> Option<&'static str> {
    Some(match c {
        '\u{00AD}' => "SHY",
        '\u{034F}' => "CGJ",
        '\u{061C}' => "ALM",
        '\u{115F}' | '\u{1160}' | '\u{3164}' | '\u{FFA0}' => "FILL",
        '\u{17B4}' | '\u{17B5}' => "KIV",
        '\u{180E}' => "MVS",
        '\u{200B}' => "ZWSP",
        '\u{200C}' => "ZWNJ",
        '\u{200D}' => "ZWJ",
        '\u{200E}' => "LRM",
        '\u{200F}' => "RLM",
        '\u{202A}' => "LRE",
        '\u{202B}' => "RLE",
        '\u{202C}' => "PDF",
        '\u{202D}' => "LRO",
        '\u{202E}' => "RLO",
        '\u{2060}' => "WJ",
        '\u{2061}'..='\u{2064}' => "INV",
        '\u{2066}' => "LRI",
        '\u{2067}' => "RLI",
        '\u{2068}' => "FSI",
        '\u{2069}' => "PDI",
        '\u{206A}'..='\u{206F}' => "FMT",
        '\u{FEFF}' => "BOM",
        '\u{FFF9}'..='\u{FFFB}' => "ANN",
        '\u{E0000}'..='\u{E007F}' => "TAG",
        _ => return None,
    })
}

/// Joiners are part of the writing in emoji and in scripts such as Persian;
/// after an ASCII character they have no business.
fn is_joiner(c: char) -> bool {
    matches!(c, '\u{200C}' | '\u{200D}' | '\u{034F}')
}

/// Whether a grapheme hides a character a reviewer should see.
pub fn hides_something(g: &str) -> bool {
    let mut chars = g.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if invisible_name(first).is_some() {
        return true;
    }
    let ascii = first.is_ascii();
    chars.any(|c| invisible_name(c).is_some() && (ascii || !is_joiner(c)))
}

/// For display: control characters become `·`, invisible ones `⟨NAME⟩`.
pub fn reveal(s: &str) -> Cow<'_, str> {
    if !s
        .chars()
        .any(|c| c.is_control() || invisible_name(c).is_some())
    {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        if c.is_control() {
            out.push('·');
        } else if let Some(name) = invisible_name(c) {
            out.push('⟨');
            out.push_str(name);
            out.push('⟩');
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

/// For text handed to herdr (tab labels, notifications): no control or
/// invisible characters at all.
pub fn clean(s: &str) -> String {
    s.chars()
        .filter(|&c| invisible_name(c).is_none())
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_characters() {
        assert!(hides_something("\u{202E}"));
        assert!(hides_something("\u{200B}"));
        assert!(hides_something("n\u{200D}"));
        // A family emoji is held together by joiners: nothing hidden.
        assert!(!hides_something("👨\u{200D}👩\u{200D}👧"));
        assert!(!hides_something("é"));
        assert!(!hides_something("a"));
    }

    #[test]
    fn reveal_and_clean() {
        assert_eq!(reveal("plain"), "plain");
        assert_eq!(reveal("a\u{200B}b\u{1b}c"), "a⟨ZWSP⟩b·c");
        assert_eq!(clean("Diff | x\u{1b}]0;t\u{7}\u{202E}y"), "Diff | x ]0;t y");
    }
}
