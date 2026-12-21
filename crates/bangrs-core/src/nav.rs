//! Drill-down navigation for the library browser.
//!
//! Pure: a `Catalog` of both browse trees, built once per scan, and a
//! `Nav` that says where the user is and which track is selected. Nothing
//! here touches Slint.

use crate::browse::Formats;
use crate::library::{AudioFormat, Track, TrackId, TrackRow};
use camino::Utf8Path;
use std::collections::HashMap;

/// Which tree the left-hand list shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BrowseMode {
    #[default]
    Folders,
    Artists,
}

/// One entry in the drill-down list. An entry with children is opened by
/// going into it; one without is a leaf whose tracks are shown.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Node {
    pub label: String,
    pub children: Vec<Node>,
    pub tracks: Formats,
}

/// Both browse trees, the library's formats and a row per track.
#[derive(Debug, Default, PartialEq)]
pub struct Catalog {
    /// Folders under the library root.
    pub folders: Node,
    /// Artists, each holding its albums as leaves.
    pub artists: Node,
    /// Every format in the library, in label order.
    pub formats: Vec<AudioFormat>,
    /// The format with the most tracks.
    pub default_format: Option<AudioFormat>,
    pub rows: HashMap<TrackId, TrackRow>,
}

/// One thing the user did in the browser.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// The Folders / Artists switch.
    Mode(BrowseMode),
    /// An entry in the left-hand list, by row. Negative rows do nothing.
    Open(i32),
    /// Up one level.
    Back,
    /// A format label from the format box. Unknown labels do nothing.
    Format(String),
    /// A row of the track list. A negative row clears the selection.
    Select(i32),
}

/// Where the user is in the browser.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Nav {
    pub mode: BrowseMode,
    /// The entries gone into, as child indices from the tree's root.
    pub path: Vec<usize>,
    /// The leaf open at the current level, if any.
    pub open: Option<usize>,
    /// The library-wide format preference.
    pub format: Option<AudioFormat>,
    /// The selected track. Kept by id, so it survives the list changing.
    pub selected: Option<TrackId>,
}

impl Catalog {
    /// Build both trees. Red stub.
    pub fn new(_tracks: &[Track], _root: &Utf8Path) -> Self {
        Catalog::default()
    }
}

impl Nav {
    /// The root of the Folders view, in the library's most common format.
    /// Red stub.
    pub fn start(_catalog: &Catalog) -> Self {
        Nav::default()
    }

    /// Red stub.
    pub fn step(self, _catalog: &Catalog, _step: Step) -> Self {
        self
    }

    /// Labels of the entries at the current level. Red stub.
    pub fn entries(&self, _catalog: &Catalog) -> Vec<String> {
        Vec::new()
    }

    /// The track list: the open leaf's tracks, else the current level's
    /// own, in the preferred format. Red stub.
    pub fn shown(&self, _catalog: &Catalog) -> Vec<TrackId> {
        Vec::new()
    }

    /// The open leaf's row in the entry list, or -1. Red stub.
    pub fn entry_row(&self) -> i32 {
        -1
    }

    /// Red stub.
    pub fn can_go_back(&self) -> bool {
        false
    }
}
