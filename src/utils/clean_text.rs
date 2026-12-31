//! Cleans text that other people will read.

/// A name, on one line: no invisible characters, single spaces. Two names that look the
/// same are then the same, and none can flip the text around it.
pub fn clean_name(raw: &str) -> String {
    let visible: String = raw.chars().filter(|&c| !is_unsafe(c) && !is_joiner(c)).collect();
    visible.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A chat line. Joiners stay: emoji and some languages are written with them.
/// Empty if there is nothing to see.
pub fn clean_line(raw: &str) -> String {
    let line: String = raw.chars().filter(|&c| !is_unsafe(c)).collect();
    if line.chars().all(|c| c.is_whitespace() || is_joiner(c)) {
        return String::new();
    }
    line.trim().into()
}

/// Control characters, characters that show nothing, and those that change the direction
/// of the text after them.
fn is_unsafe(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}'
            | '\u{180B}'..='\u{180F}' | '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}' | '\u{2800}' | '\u{3164}' | '\u{FEFF}' | '\u{FFA0}'
            | '\u{FFF0}'..='\u{FFFB}' | '\u{1D173}'..='\u{1D17A}' | '\u{E0000}'..='\u{E0FFF}')
}

/// Invisible, but part of how emoji and some scripts are written.
fn is_joiner(c: char) -> bool {
    matches!(c, '\u{200C}' | '\u{200D}' | '\u{FE00}'..='\u{FE0F}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_has_nothing_invisible() {
        assert_eq!(clean_name("  Ana \u{00A0} B\u{0007} "), "Ana B");
        for hidden in ['\u{200B}', '\u{200D}', '\u{202E}', '\u{2066}', '\u{3164}', '\u{FE0F}', '\u{FEFF}', '\u{E0041}']
        {
            assert_eq!(clean_name(&format!("{hidden}A{hidden}na{hidden}")), "Ana", "{hidden:?}");
        }
        assert_eq!(clean_name("José Ñandú 王 👍🏽"), "José Ñandú 王 👍🏽");
    }

    #[test]
    fn a_chat_line_keeps_its_emoji_but_not_tricks() {
        assert_eq!(clean_line(" ❤\u{FE0F} 👩\u{200D}🚀 "), "❤\u{FE0F} 👩\u{200D}🚀");
        assert_eq!(clean_line("abc\u{202E}def"), "abcdef");
        assert_eq!(clean_line("\u{200D} \u{200B}\u{FE0F}"), "", "nothing to see");
    }
}
