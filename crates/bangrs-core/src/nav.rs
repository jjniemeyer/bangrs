//! Drill-down navigation for the library browser.
//!
//! Pure: a `Catalog` of both browse trees, built once per scan, and a
//! `Nav` that says where the user is and which track is selected. Nothing
//! here touches Slint.

use crate::browse::{
    Folder, Formats, by_artist, choose, default_format, folder_tree, group, library_formats,
};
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

/// What the entries at the current level are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    Folder,
    Artist,
    Album,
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
    pub fn new(tracks: &[Track], root: &Utf8Path) -> Self {
        let albums = group(tracks);
        let artists = by_artist(&albums)
            .into_iter()
            .map(|(artist, albums)| Node {
                label: artist.name.clone(),
                children: albums
                    .into_iter()
                    .map(|a| Node {
                        label: a.title.clone(),
                        children: vec![],
                        tracks: a.tracks.clone(),
                    })
                    .collect(),
                tracks: Formats::new(),
            })
            .collect();
        Catalog {
            folders: folder_node(folder_tree(tracks, root)),
            artists: Node {
                children: artists,
                ..Node::default()
            },
            formats: library_formats(tracks),
            default_format: default_format(tracks),
            rows: tracks.iter().map(|t| (t.id, TrackRow::from(t))).collect(),
        }
    }

    pub fn tree(&self, mode: BrowseMode) -> &Node {
        match mode {
            BrowseMode::Folders => &self.folders,
            BrowseMode::Artists => &self.artists,
        }
    }

    /// The rows for `ids`, in order.
    pub fn rows_of(&self, ids: &[TrackId]) -> Vec<TrackRow> {
        ids.iter()
            .filter_map(|id| self.rows.get(id).cloned())
            .collect()
    }
}

fn folder_node(f: Folder) -> Node {
    Node {
        label: f.name,
        children: f.children.into_iter().map(folder_node).collect(),
        tracks: f.tracks,
    }
}

impl Nav {
    /// The root of the Folders view, in the library's most common format.
    pub fn start(catalog: &Catalog) -> Self {
        Nav {
            format: catalog.default_format,
            ..Nav::default()
        }
    }

    pub fn step(self, catalog: &Catalog, step: Step) -> Self {
        match step {
            Step::Mode(mode) => Nav {
                mode,
                path: vec![],
                open: None,
                ..self
            },
            Step::Open(row) => match self.child(catalog, row) {
                Some((i, true)) => Nav {
                    open: Some(i),
                    ..self
                },
                Some((i, false)) => Nav {
                    path: [&self.path[..], &[i]].concat(),
                    open: None,
                    ..self
                },
                None => self,
            },
            Step::Back => Nav {
                path: self.path[..self.path.len().saturating_sub(1)].to_vec(),
                open: None,
                ..self
            },
            Step::Format(label) => Nav {
                format: catalog
                    .formats
                    .iter()
                    .find(|f| f.label() == label)
                    .copied()
                    .or(self.format),
                ..self
            },
            Step::Select(row) => {
                let shown = self.shown(catalog);
                Nav {
                    selected: usize::try_from(row)
                        .ok()
                        .and_then(|i| shown.get(i).copied()),
                    ..self
                }
            }
        }
    }

    pub fn entry_kind(&self) -> EntryKind {
        match (self.mode, self.path.is_empty()) {
            (BrowseMode::Folders, _) => EntryKind::Folder,
            (BrowseMode::Artists, true) => EntryKind::Artist,
            (BrowseMode::Artists, false) => EntryKind::Album,
        }
    }

    /// Labels of the entries at the current level.
    pub fn entries(&self, catalog: &Catalog) -> Vec<String> {
        self.level(catalog)
            .map(|n| n.children.iter().map(|c| c.label.clone()).collect())
            .unwrap_or_default()
    }

    /// The track list: the open leaf's tracks, else the current level's
    /// own, in the preferred format.
    pub fn shown(&self, catalog: &Catalog) -> Vec<TrackId> {
        self.source(catalog)
            .and_then(|tracks| choose(tracks, self.format))
            .map(|(_, ids)| ids.to_vec())
            .unwrap_or_default()
    }

    /// Where the track list comes from, in every format: the open leaf,
    /// else the current level.
    pub fn source<'a>(&self, catalog: &'a Catalog) -> Option<&'a Formats> {
        self.level(catalog)
            .map(|n| self.open.and_then(|i| n.children.get(i)).unwrap_or(n))
            .map(|n| &n.tracks)
    }

    /// The open leaf's row in the entry list, or -1.
    pub fn entry_row(&self) -> i32 {
        self.open.map_or(-1, |i| i as i32)
    }

    pub fn can_go_back(&self) -> bool {
        !self.path.is_empty()
    }

    /// Entry `row` at the current level, and whether it is a leaf.
    fn child(&self, catalog: &Catalog, row: i32) -> Option<(usize, bool)> {
        let i = usize::try_from(row).ok()?;
        let child = self.level(catalog)?.children.get(i)?;
        Some((i, child.children.is_empty()))
    }

    /// The node the entry list shows.
    fn level<'a>(&self, catalog: &'a Catalog) -> Option<&'a Node> {
        self.path
            .iter()
            .try_fold(catalog.tree(self.mode), |n, &i| n.children.get(i))
    }
}

/// A level, and the leaf open there.
type Place = (Vec<usize>, Option<usize>);

/// Where most of the tracks `ids` are now. The first place wins a tie.
fn place_of_most(root: &Node, ids: &[TrackId]) -> Option<Place> {
    let places: Vec<Place> = ids.iter().filter_map(|&id| place_of(root, id)).collect();
    let counts: HashMap<&Place, usize> = places.iter().fold(HashMap::new(), |mut counts, place| {
        *counts.entry(place).or_default() += 1;
        counts
    });
    // `max_by_key` returns the last of equals, so go backwards.
    places.iter().rev().max_by_key(|p| counts[p]).cloned()
}

impl Nav {
    /// The same place in `new`. If tracks were shown, go to where most of
    /// them are now. Otherwise follow the names down, and stop where one is
    /// gone.
    pub fn moved(self, old: &Catalog, new: &Catalog) -> Self {
        let shown: Vec<TrackId> = self
            .source(old)
            .into_iter()
            .flat_map(|formats| formats.values().flatten().copied())
            .collect();
        let (path, open) =
            place_of_most(new.tree(self.mode), &shown).unwrap_or_else(|| self.same_names(old, new));
        Nav {
            path,
            open,
            format: self
                .format
                .filter(|f| new.formats.contains(f))
                .or(new.default_format),
            selected: self.selected.filter(|id| new.rows.contains_key(id)),
            ..self
        }
    }

    fn same_names(&self, old: &Catalog, new: &Catalog) -> Place {
        let start = (old.tree(self.mode), new.tree(self.mode));
        let path = self
            .path
            .iter()
            .scan(start, |(a, b), &i| {
                let j = same_child(a, b, i)?;
                *a = &a.children[i];
                *b = &b.children[j];
                Some(j)
            })
            .collect();
        (path, None)
    }
}

/// The level and open leaf that show track `id`.
fn place_of(root: &Node, id: TrackId) -> Option<Place> {
    let holds = |n: &Node| n.tracks.values().flatten().any(|&t| t == id);
    if holds(root) {
        return Some((vec![], None));
    }
    root.children
        .iter()
        .enumerate()
        .find_map(|(i, child)| match child.children.is_empty() {
            true => holds(child).then_some((vec![], Some(i))),
            false => place_of(child, id).map(|(rest, open)| ([&[i][..], &rest[..]].concat(), open)),
        })
}

/// Child `i` of `old`, found in `new` by its name. Among equal names it
/// keeps its position.
fn same_child(old: &Node, new: &Node, i: usize) -> Option<usize> {
    let label = &old.children.get(i)?.label;
    let nth = old.children[..i]
        .iter()
        .filter(|c| c.label == *label)
        .count();
    new.children
        .iter()
        .enumerate()
        .filter(|(_, c)| c.label == *label)
        .nth(nth)
        .map(|(j, _)| j)
}
