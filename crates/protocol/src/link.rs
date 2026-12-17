//! Links in chat messages: where they are in a text (to make them
//! clickable) and their previews (title, description, site and a small
//! picture), which the sender fetches and sends right after the text, so the
//! sites only ever see the sender, who chose the link.

use std::ops::Range;

use crate::chat::BIDI_CONTROLS;

/// Longest link kept, in characters.
pub const MAX_LINK_CHARS: usize = 2048;
/// Longest title, description and site name of a preview, in characters.
pub const MAX_PREVIEW_TITLE_CHARS: usize = 200;
pub const MAX_PREVIEW_DESCRIPTION_CHARS: usize = 300;
pub const MAX_PREVIEW_SITE_CHARS: usize = 80;
/// Largest picture of a preview (the sender shrinks it first).
pub const MAX_PREVIEW_IMAGE_BYTES: u64 = 300 * 1024;

const SCHEMES: [&str; 2] = ["https://", "http://"];

/// Where the `http(s)://` links are in `text`, as byte ranges, in order.
/// A link ends at a space or at a character that cannot be in one; closing
/// punctuation right after it (`.`, `,`, `)` without its `(`…) is left out.
pub fn find_links(text: &str) -> Vec<Range<usize>> {
    let mut links = Vec::new();
    let mut from = 0;
    while let Some((start, scheme)) = next_scheme(text, from) {
        // Only at the start of a word: not in "xhttps://".
        let starts_word = text[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric());
        let rest = &text[start..];
        let len = rest
            .char_indices()
            .find(|&(_, c)| !link_char(c))
            .map_or(rest.len(), |(i, _)| i);
        let len = trim_link(&rest[..len]);
        if starts_word && len > scheme.len() && rest[..len].chars().count() <= MAX_LINK_CHARS {
            links.push(start..start + len);
            from = start + len;
        } else {
            from = start + scheme.len();
        }
    }
    links
}

/// Whether `url` is a whole link, as [`find_links`] finds them.
pub fn is_link(url: &str) -> bool {
    find_links(url).first() == Some(&(0..url.len()))
}

fn next_scheme(text: &str, from: usize) -> Option<(usize, &'static str)> {
    SCHEMES
        .iter()
        .filter_map(|scheme| {
            text[from..]
                .to_ascii_lowercase()
                .find(scheme)
                .map(|i| (from + i, *scheme))
        })
        .min_by_key(|&(i, _)| i)
}

fn link_char(c: char) -> bool {
    !(c.is_whitespace()
        || c.is_control()
        || BIDI_CONTROLS.contains(&c)
        || matches!(c, '<' | '>' | '"' | '`' | '{' | '}' | '|' | '\\' | '^'))
}

/// The length of `link` without the punctuation that more likely closes the
/// sentence around it.
fn trim_link(link: &str) -> usize {
    let mut end = link.len();
    loop {
        let Some(last) = link[..end].chars().next_back() else {
            return end;
        };
        let closes_unopened =
            |open: char| link[..end].matches(open).count() < link[..end].matches(last).count();
        let drop = match last {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' => true,
            ')' => closes_unopened('('),
            ']' => closes_unopened('['),
            _ => false,
        };
        if !drop {
            return end;
        }
        end -= last.len_utf8();
    }
}

/// One line of text for a preview: no control or direction characters,
/// spaces collapsed, at most `max` characters (cut with "…").
pub(crate) fn clean_line(text: &str, max: usize) -> String {
    let words: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
        .collect();
    let line: String = words
        .join(" ")
        .chars()
        .filter(|c| !BIDI_CONTROLS.contains(c))
        .collect();
    if line.chars().count() <= max {
        return line;
    }
    let mut cut: String = line.chars().take(max.saturating_sub(1)).collect();
    cut.truncate(cut.trim_end().len());
    cut.push('…');
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    fn links(text: &str) -> Vec<&str> {
        find_links(text).into_iter().map(|r| &text[r]).collect()
    }

    #[test]
    fn finds_links_in_text() {
        assert_eq!(
            links("olha https://www.youtube.com/watch?v=abc123 que massa"),
            ["https://www.youtube.com/watch?v=abc123"]
        );
        assert_eq!(
            links("dois: http://a.com/x e HTTPS://B.com/y."),
            ["http://a.com/x", "HTTPS://B.com/y"]
        );
        assert_eq!(
            links("(veja https://pt.wikipedia.org/wiki/Fogo_(desambiguação))"),
            ["https://pt.wikipedia.org/wiki/Fogo_(desambiguação)"]
        );
        assert_eq!(links("fim https://a.com/!?"), ["https://a.com/"]);
        assert_eq!(links("<https://a.com/b>"), ["https://a.com/b"]);
        assert!(links("sem link, só https:// e ftp://a.com").is_empty());
        assert!(links("xhttps://a.com").is_empty());
        assert!(links("javascript:alert(1)").is_empty());
    }

    #[test]
    fn whole_links_only() {
        assert!(is_link("https://store.steampowered.com/app/620/"));
        assert!(!is_link("https://a.com b"));
        assert!(!is_link(" https://a.com"));
        assert!(!is_link("file:///etc/passwd"));
        assert!(!is_link(&format!(
            "https://a.com/{}",
            "x".repeat(MAX_LINK_CHARS)
        )));
    }

    #[test]
    fn cleans_preview_lines() {
        assert_eq!(
            clean_line("  Um\n título\t\u{202e}aqui ", 50),
            "Um título aqui"
        );
        assert_eq!(clean_line("abcdef ghij", 8), "abcdef…");
    }
}
