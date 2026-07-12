//! Track-list model with cached projection.
//!
//! UI-thread-only (`Rc` + `RefCell`): `ModelNotify` is `!Send + !Sync`. Each row
//! keeps its source `TrackRow` alongside the pre-projected list item, so the
//! projection cost is paid once per library swap rather than on every timer tick.

use bangrs_core::TrackRow;
use slint::{Model, ModelNotify, ModelTracker, StandardListViewItem};
use std::cell::{Ref, RefCell};
use std::rc::Rc;

#[derive(Debug, Clone)]
pub struct TrackListRow {
    pub src: TrackRow,
    pub view: StandardListViewItem,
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
    pub fn replace_all(&self, _src_rows: &[TrackRow]) {
        todo!()
    }

    /// Pure projection `TrackRow` -> `StandardListViewItem`.
    pub fn project(_t: &TrackRow) -> StandardListViewItem {
        todo!()
    }

    /// Read-only access to current rows.
    pub fn rows(&self) -> Ref<'_, Vec<TrackListRow>> {
        self.rows.borrow()
    }
}

impl Model for TrackListModel {
    type Data = StandardListViewItem;

    fn row_count(&self) -> usize {
        todo!()
    }

    fn row_data(&self, _row: usize) -> Option<Self::Data> {
        todo!()
    }

    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.notify
    }

    fn as_any(&self) -> &dyn core::any::Any {
        // Required: the default impl makes ModelRc::as_any().downcast_ref() return None.
        self
    }
}
