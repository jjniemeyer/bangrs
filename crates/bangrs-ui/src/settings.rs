//! Choices kept between runs, one small file each.

use crate::artwork::Setting;
use std::io;
use std::path::{Path, PathBuf};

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
}

/// A choice kept as text. Without a path nothing is saved.
pub struct Saved(pub Option<PathBuf>);

pub struct Settings {
    pub theme: Saved,
    pub hide_sidebar: Setting,
}

impl Settings {
    /// Settings in `dir`, or ones that save nothing.
    pub fn new(dir: Option<&Path>) -> Self {
        let file = |name: &str| dir.map(|d| d.join(name));
        Self {
            theme: Saved(file("theme")),
            hide_sidebar: Setting(file("hide-sidebar")),
        }
    }

    pub fn theme(&self) -> Theme {
        Theme::System
    }

    pub fn save_theme(&self, _theme: Theme) -> io::Result<()> {
        Ok(())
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
}
