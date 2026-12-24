use std::fmt;

/// A MusicBrainz release ID. It keeps only the number, so text from a
/// file's tag can't reach a path or a URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReleaseId(pub u128);

impl ReleaseId {
    /// Accepts only the 8-4-4-4-12 hexadecimal form.
    pub fn parse(s: &str) -> Option<Self> {
        let fits = |(i, b): (usize, u8)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        };
        let valid = s.len() == 36 && s.bytes().enumerate().all(fits);
        valid
            .then(|| u128::from_str_radix(&s.replace('-', ""), 16).ok())?
            .map(Self)
    }
}

/// The hyphenated form, in lowercase.
impl fmt::Display for ReleaseId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let h = format!("{:032x}", self.0);
        let parts = [&h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]];
        f.write_str(&parts.join("-"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_id_prints_in_lowercase() {
        let lower = "00a1b2c3-d4e5-4f60-8a9b-0c1d2e3f4a5b";
        let mixed = "00A1b2C3-d4E5-4f60-8A9b-0c1D2e3F4a5B";
        [lower, mixed, &lower.to_uppercase()]
            .into_iter()
            .for_each(|s| {
                let printed = ReleaseId::parse(s).map(|r| r.to_string());
                assert_eq!(printed.as_deref(), Some(lower), "from {s}");
            });
    }

    #[test]
    fn other_text_is_not_a_release_id() {
        [
            "",
            // 35 and 37 characters.
            "00a1b2c3-d4e5-4f60-8a9b-0c1d2e3f4a5",
            "00a1b2c3-d4e5-4f60-8a9b-0c1d2e3f4a5b6",
            // No hyphens, then 36 digits, then a hyphen out of place.
            "00a1b2c3d4e54f608a9b0c1d2e3f4a5b",
            "00a1b2c3d4e54f608a9b0c1d2e3f4a5b0000",
            "00a1b2c-3d4e5-4f60-8a9b-0c1d2e3f4a5b",
            // Not hexadecimal.
            "g0a1b2c3-d4e5-4f60-8a9b-0c1d2e3f4a5b",
            "+0a1b2c3-d4e5-4f60-8a9b-0c1d2e3f4a5b",
            "../../..-d4e5-4f60-8a9b-0c1d2e3f4a5b",
            // 36 bytes, but 18 characters.
            "éééééééééééééééééé",
        ]
        .into_iter()
        .for_each(|s| assert_eq!(ReleaseId::parse(s), None, "{s:?}"));
    }
}
