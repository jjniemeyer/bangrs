//! Track-list model with cached projection.
//!
//! UI-thread-only (`Rc` + `RefCell`): `ModelNotify` is `!Send + !Sync`. Each row
//! keeps its source `TrackRow` alongside the pre-projected list item, so the
//! projection cost is paid once per library swap rather than on every timer tick.

use crate::{RowIcon, RowItem};
use bangrs_core::TrackRow;
use slint::{Model, ModelNotify, ModelTracker};
use std::cell::{Ref, RefCell};
use std::rc::Rc;

#[derive(Debug, Clone)]
pub struct TrackListRow {
    pub src: TrackRow,
    pub view: RowItem,
}

pub struct TrackListModel {
    rows: RefCell<Vec<TrackListRow>>,
    notify: ModelNotify,
}

impl TrackListModel {
    pub fn new() -> Rc<Self> {
        Rc::new(Self {
            rows: RefCell::new(Vec::new()),
            notify: ModelNotify::default(),
        })
    }

    /// Replace all rows, projecting each `TrackRow` once. Emits a reset notification.
    pub fn replace_all(&self, src_rows: &[TrackRow]) {
        let projected: Vec<TrackListRow> = src_rows
            .iter()
            .map(|t| TrackListRow {
                src: t.clone(),
                view: Self::project(t),
            })
            .collect();
        *self.rows.borrow_mut() = projected;
        self.notify.reset();
    }

    /// Pure projection `TrackRow` -> `RowItem`.
    pub fn project(t: &TrackRow) -> RowItem {
        let label = match t.artist.is_empty() {
            true => t.title.clone(),
            false => format!("{} — {}", t.artist, t.title),
        };
        RowItem {
            label: label.into(),
            title: t.title.as_str().into(),
            icon: RowIcon::Blank,
            number: t.number.map(|n| n.to_string()).unwrap_or_default().into(),
            artist: t.artist.as_str().into(),
            time: clock(t.duration_ms).into(),
        }
    }

    /// Read-only access to current rows.
    pub fn rows(&self) -> Ref<'_, Vec<TrackListRow>> {
        self.rows.borrow()
    }
}

/// Minutes and seconds, such as "3:05" or "61:05".
fn clock(ms: u64) -> String {
    let secs = ms / 1000;
    format!("{}:{:02}", secs / 60, secs % 60)
}

impl Model for TrackListModel {
    type Data = RowItem;

    fn row_count(&self) -> usize {
        self.rows.borrow().len()
    }

    fn row_data(&self, row: usize) -> Option<Self::Data> {
        self.rows.borrow().get(row).map(|r| r.view.clone())
    }

    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.notify
    }

    fn as_any(&self) -> &dyn core::any::Any {
        // Required: the default impl makes ModelRc::as_any().downcast_ref() return None.
        self
    }
}
