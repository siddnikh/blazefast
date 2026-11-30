//! What an agent's reply may contain, and how it and chat names appear in
//! the menu-bar item.

use crate::i18n::Locale;

/// The longest reply an agent may send, in characters.
pub const MAX_REPLY: usize = 4096;
/// The longest reply the menu-bar item shows whole, and so may send.
pub const MENU_REPLY: usize = 80;
/// How much of a chat's name the menu-bar item shows.
const MENU_NAME: usize = 40;

/// Whether `text` would mention everyone in a group: the `@all` token in any
/// case, or a localized alias the composer turns into it.
pub fn mentions_everyone(text: &str) -> bool {
    if crate::mentions::has_everyone_token(&text.to_lowercase()) {
        return true;
    }
    Locale::ALL.iter().any(|locale| {
        let mut copy = text.to_owned();
        crate::mentions::rewrite_alias(&mut copy, &crate::mentions::everyone_alias(*locale))
    })
}

/// Characters that change how text reads without being seen: direction
/// overrides and isolates, and zero-width characters other than the joiner
/// and variation selectors emoji are built with.
pub fn is_hidden(character: char) -> bool {
    matches!(
        character,
        '\u{061C}'
            | '\u{200B}'
            | '\u{200C}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}'
            | '\u{00AD}'
            | '\u{180E}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{E0000}'..='\u{E007F}'
    )
}

/// Why an agent's reply may not be sent at all, whoever approves it. What
/// the owner reads must be what goes out, so nothing is ever stripped.
pub fn refusal(text: &str) -> Option<&'static str> {
    if text.trim().is_empty() {
        return Some("the reply is empty");
    }
    if text.chars().count() > MAX_REPLY {
        return Some("the reply is too long");
    }
    if text
        .chars()
        .any(|character| character.is_control() && character != '\n' && character != '\t')
    {
        return Some("the reply contains control characters");
    }
    if text.chars().any(is_hidden) {
        return Some("the reply contains invisible or direction-changing characters");
    }
    if mentions_everyone(text) {
        return Some("replies may not mention everyone");
    }
    None
}

/// Whether the menu-bar item shows `text` whole on one line, so it may be
/// sent from there. Anything else is sent only from the review dialog.
pub fn fits_menu(text: &str) -> bool {
    refusal(text).is_none() && !text.contains(['\n', '\t']) && text.chars().count() <= MENU_REPLY
}

/// A chat name as the menu-bar item shows it: on one line, without
/// characters that could reorder the line around it, and shortened.
/// Names come from other people too.
pub fn menu_name(name: &str) -> String {
    let mut clean = String::new();
    for character in name.chars() {
        if character.is_control() || character.is_whitespace() {
            if !clean.ends_with(' ') && !clean.is_empty() {
                clean.push(' ');
            }
        } else if !is_hidden(character) {
            clean.push(character);
        }
    }
    let clean = clean.trim_end();
    if clean.chars().count() > MENU_NAME {
        let mut short: String = clean.chars().take(MENU_NAME - 1).collect();
        short.push('…');
        short
    } else if clean.is_empty() {
        "a chat".to_owned()
    } else {
        clean.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everyone_is_refused_in_any_spelling() {
        assert!(mentions_everyone("hi @all"));
        assert!(mentions_everyone("hi @ALL"));
        assert!(mentions_everyone("@todos olá"));
        assert!(!mentions_everyone("mail me at all@example.com"));
        assert!(!mentions_everyone("all of you"));
        assert_eq!(
            refusal("hello @all"),
            Some("replies may not mention everyone")
        );
    }

    #[test]
    fn the_menu_sends_only_what_it_shows_whole() {
        assert!(fits_menu("Sounds good, see you at 8"));
        assert!(!fits_menu("first line\nsecond line"));
        assert!(!fits_menu(&"a".repeat(MENU_REPLY + 1)));
        assert!(fits_menu(&"a".repeat(MENU_REPLY)));
        // Bidi overrides and zero-width characters are refused outright:
        // stripping them would send something other than what was shown.
        for hidden in ["pay \u{202E}lapyap", "ok\u{200B}", "\u{2066}x\u{2069}"] {
            assert!(!fits_menu(hidden));
            assert!(refusal(hidden).is_some());
        }
        assert!(refusal("bell\u{7}").is_some());
        assert!(refusal("  ").is_some());
        // Emoji built with joiners and variation selectors are fine.
        assert!(fits_menu("👨‍👩‍👧 ❤️"));
        // Long text is refused only past the reply limit, and multi-line
        // text goes to the review dialog.
        assert!(refusal("line\nline").is_none());
    }

    #[test]
    fn menu_names_are_one_short_clean_line() {
        assert_eq!(menu_name("Ana\nBeatriz"), "Ana Beatriz");
        assert_eq!(menu_name("\u{202E}evil"), "evil");
        assert_eq!(menu_name(""), "a chat");
        let long = menu_name(&"x".repeat(100));
        assert_eq!(long.chars().count(), 40);
        assert!(long.ends_with('…'));
    }
}
