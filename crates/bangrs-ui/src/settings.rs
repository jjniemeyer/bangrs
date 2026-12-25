//! Choices kept between runs, one small file each.

use crate::artwork::Setting;
use std::path::{Path, PathBuf};
use std::{fs, io};

/// Which colors the window uses. The window counts them 0, 1, 2.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

impl Theme {
    pub fn from_index(i: i32) -> Self {
        match i {
            1 => Self::Light,
            2 => Self::Dark,
            _ => Self::System,
        }
    }

    pub fn index(self) -> i32 {
        match self {
            Self::System => 0,
            Self::Light => 1,
            Self::Dark => 2,
        }
    }

    /// What the file holds.
    fn word(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

/// A choice kept as text. Without a path nothing is saved.
pub struct Saved(pub Option<PathBuf>);

impl Saved {
    fn read(&self) -> Option<String> {
        fs::read_to_string(self.0.as_ref()?).ok()
    }

    fn write(&self, text: &str) -> io::Result<()> {
        self.0.as_ref().map_or(Ok(()), |p| {
            p.parent().map_or(Ok(()), fs::create_dir_all)?;
            fs::write(p, text)
        })
    }
}

pub struct Settings {
    pub theme: Saved,
    pub hide_sidebar: Setting,
    pub volume: Saved,
}

impl Settings {
    /// Settings in `dir`, or ones that save nothing.
    pub fn new(dir: Option<&Path>) -> Self {
        let file = |name: &str| dir.map(|d| d.join(name));
        Self {
            theme: Saved(file("theme")),
            hide_sidebar: Setting(file("hide-sidebar")),
            volume: Saved(file("volume")),
        }
    }

    pub fn theme(&self) -> Theme {
        let word = self.theme.read().unwrap_or_default();
        [Theme::Light, Theme::Dark]
            .into_iter()
            .find(|t| t.word() == word.trim())
            .unwrap_or_default()
    }

    pub fn save_theme(&self, theme: Theme) -> io::Result<()> {
        self.theme.write(theme.word())
    }

    /// The saved level, or full.
    pub fn volume(&self) -> f32 {
        self.volume
            .read()
            .and_then(|text| text.trim().parse().ok())
            .filter(|level| *level > 0.0 && *level <= 1.0)
            .unwrap_or(1.0)
    }

    /// Silence isn't saved, so bangrs never starts silent.
    pub fn save_volume(&self, level: f32) -> io::Result<()> {
        match level > 0.0 {
            true => self.volume.write(&level.to_string()),
            false => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_theme_file_means_system() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("theme"), "purple").unwrap();
        let settings = Settings::new(Some(dir.path()));
        assert_eq!(settings.theme(), Theme::System);
    }

    #[test]
    fn a_muted_level_is_not_saved() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::new(Some(dir.path()));
        assert_eq!(settings.volume(), 1.0, "full at first");
        settings.save_volume(0.4).unwrap();
        settings.save_volume(0.0).unwrap();
        assert_eq!(settings.volume(), 0.4);
        std::fs::write(dir.path().join("volume"), "0").unwrap();
        assert_eq!(settings.volume(), 1.0, "never silent at launch");
    }
}
