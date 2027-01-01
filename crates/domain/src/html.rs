//! Spotify's texts about playlists and artists come as HTML.

/// The text without its tags (they are mostly links to artists).
pub fn plain_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = rest.find(['<', '&']) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.find(if rest.starts_with('<') { '>' } else { ';' });
        let known = end.and_then(|end| Some((markup(&rest[..=end])?, end + 1)));
        // A lone "<" or "&" is only text.
        let (text, len) = known.unwrap_or((rest.chars().next(), 1));
        out.extend(text);
        rest = &rest[len..];
    }
    out + rest
}

/// What a tag ("nothing", or a line break) or an entity like `&amp;` stands for.
/// `None` when it is neither.
fn markup(s: &str) -> Option<Option<char>> {
    if let Some(tag) = s.strip_prefix('<') {
        let tag = tag.to_ascii_lowercase();
        let named = tag.starts_with(|c: char| c == '/' || c.is_ascii_alphabetic());
        let line = tag.starts_with("br") || tag.starts_with("/p>");
        return named.then_some(line.then_some('\n'));
    }
    let name = s.strip_prefix('&')?.strip_suffix(';')?;
    let number = name
        .strip_prefix('#')
        .and_then(|n| match n.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok(),
            None => n.parse().ok(),
        });
    let c = match name {
        "quot" => '"',
        "apos" => '\'',
        "lt" => '<',
        "gt" => '>',
        "amp" => '&',
        "nbsp" => ' ',
        _ => char::from_u32(number?)?,
    };
    Some(Some(c))
}

#[cfg(test)]
mod tests {
    use super::plain_text;

    #[test]
    fn html_becomes_plain_text() {
        let html = "<a href=\"spotify:artist:x\">Ed&#39;s</a> &quot;R&amp;B&quot; &#x26; soul<br/>AT&T; 1 < 2 & 3 > 2";
        assert_eq!(plain_text(html), "Ed's \"R&B\" & soul\nAT&T; 1 < 2 & 3 > 2");
        assert_eq!(plain_text("čisto"), "čisto");
        assert_eq!(plain_text("a <"), "a <");
    }
}
