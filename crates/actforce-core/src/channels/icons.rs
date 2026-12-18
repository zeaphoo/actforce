//! Curated channel icon catalog.
//!
//! `channels.icon` stores a stable preset id from [`ICON_IDS`]. The picker in
//! the web client mirrors this list (`web/src/lib/channels/icons.js`) so every
//! channel renders an icon from the same Lucide outline family and sizing
//! system. Arbitrary SVG/URL values are rejected: custom image uploads, if
//! added later, should become a separate icon source rather than widening this
//! field.

pub const ICON_IDS: &[&str] = &[
    // General
    "hash",
    "megaphone",
    "bell",
    "pin",
    "bookmark",
    "star",
    "flag",
    "sparkles",
    // Collaboration
    "users",
    "briefcase",
    "target",
    "rocket",
    "lightbulb",
    "clipboard-list",
    "calendar",
    "coffee",
    // Content
    "file-text",
    "book-open",
    "globe",
    "image",
    "video",
    "palette",
    "camera",
    "music",
    // Service
    "life-buoy",
    "headphones",
    "ticket",
    "mail",
    "message-square",
    "messages-square",
    "shopping-bag",
    "heart",
    // Tech
    "code",
    "wrench",
    "database",
    "bar-chart-3",
    "shield",
    "zap",
    "terminal",
    "cpu",
    // Other
    "folder",
    "archive",
    "gift",
    "award",
    "trophy",
    "compass",
    "map",
    "clock",
];

pub const ICON_COLOR_IDS: &[&str] = &["coral", "amber", "green", "blue", "slate"];

pub fn is_valid_icon(id: &str) -> bool {
    ICON_IDS.contains(&id)
}

pub fn is_valid_icon_color(id: &str) -> bool {
    ICON_COLOR_IDS.contains(&id)
}

/// True when `value` is a short emoji sequence (including variation selectors
/// and ZWJ joins) that can be stored in `channels.icon` as an alternative to a
/// preset id. Mirrors `isEmojiIcon` in web/src/lib/channels/icons.js.
pub fn is_emoji_icon(value: &str) -> bool {
    let chars: Vec<char> = value.trim().chars().collect();
    if chars.is_empty() || chars.len() > 16 {
        return false;
    }
    let mut has_emoji = false;
    for ch in chars {
        let cp = ch as u32;
        let allowed = matches!(
            cp,
            0x1F000..=0x1FAFF
                | 0x2600..=0x27BF
                | 0x2300..=0x23FF
                | 0x2B00..=0x2BFF
                | 0x2190..=0x21FF
                | 0x25AA..=0x25FE
                | 0x2934..=0x2935
                | 0xE0020..=0xE007F
                | 0xFE0F
                | 0xFE0E
                | 0x200D
                | 0x20E3
                | 0x00A9
                | 0x00AE
                | 0x203C
                | 0x2049
                | 0x2122
                | 0x2139
                | 0x24C2
                | 0x3030
                | 0x303D
                | 0x3297
                | 0x3299
        );
        if !allowed {
            return false;
        }
        if !matches!(cp, 0xFE0E | 0xFE0F | 0x200D | 0x20E3) {
            has_emoji = true;
        }
    }
    has_emoji
}

pub fn validate_icon(id: &str) -> Result<(), String> {
    if is_valid_icon(id) || is_emoji_icon(id) {
        Ok(())
    } else {
        Err(format!("unsupported channel icon: {id}"))
    }
}

pub fn validate_icon_color(id: &str) -> Result<(), String> {
    if is_valid_icon_color(id) {
        Ok(())
    } else {
        Err(format!("unsupported channel icon color: {id}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn icon_ids_are_unique_slugs() {
        let mut seen = BTreeSet::new();
        for id in ICON_IDS {
            assert!(seen.insert(*id), "duplicate icon id: {id}");
            assert!(
                id.chars()
                    .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-'),
                "icon id must be a lowercase slug: {id}"
            );
        }
    }

    #[test]
    fn validation_rejects_unknown_ids() {
        assert!(validate_icon("hash").is_ok());
        assert!(validate_icon("not-an-icon").is_err());
        assert!(validate_icon("<svg></svg>").is_err());
        assert!(validate_icon("😀").is_ok());
        assert!(validate_icon("👩‍💻").is_ok());
        assert!(validate_icon("中文").is_err());
        assert!(validate_icon_color("coral").is_ok());
        assert!(validate_icon_color("#ff0000").is_err());
    }
}
