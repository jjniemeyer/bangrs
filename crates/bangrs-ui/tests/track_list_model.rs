use bangrs_core::{TrackId, TrackRow};
use bangrs_ui::TrackListModel;
use slint::{Model, ModelRc};

fn row(id: u64, artist: &str, title: &str) -> TrackRow {
    TrackRow {
        id: TrackId(id),
        number: None,
        title: title.to_string(),
        artist: artist.to_string(),
        album: String::new(),
        duration_ms: 0,
    }
}

#[test]
fn model_starts_empty() {
    let model = TrackListModel::new();
    assert_eq!(model.row_count(), 0);
    assert!(model.row_data(0).is_none());
}

#[test]
fn replace_all_sets_rows() {
    let model = TrackListModel::new();
    model.replace_all(&[
        row(1, "Artist A", "Song A"),
        row(2, "Artist B", "Song B"),
        row(3, "Artist C", "Song C"),
    ]);
    assert_eq!(model.row_count(), 3);
    assert_eq!(
        model.row_data(0).unwrap().label.as_str(),
        "Artist A — Song A"
    );
    assert_eq!(
        model.row_data(2).unwrap().label.as_str(),
        "Artist C — Song C"
    );
}

#[test]
fn replace_all_empties_existing() {
    let model = TrackListModel::new();
    model.replace_all(&[
        row(1, "A", "1"),
        row(2, "B", "2"),
        row(3, "C", "3"),
        row(4, "D", "4"),
        row(5, "E", "5"),
    ]);
    assert_eq!(model.row_count(), 5);
    model.replace_all(&[]);
    assert_eq!(model.row_count(), 0);
    assert!(model.row_data(0).is_none());
}

#[test]
fn replace_all_replaces_existing() {
    let model = TrackListModel::new();
    model.replace_all(&[row(1, "Old", "Old Title")]);
    assert_eq!(model.row_data(0).unwrap().label.as_str(), "Old — Old Title");
    model.replace_all(&[row(99, "New", "New Title"), row(100, "New2", "New Title 2")]);
    assert_eq!(model.row_count(), 2);
    assert_eq!(model.row_data(0).unwrap().label.as_str(), "New — New Title");
    assert_eq!(
        model.row_data(1).unwrap().label.as_str(),
        "New2 — New Title 2"
    );
}

#[test]
fn projection_uses_title_only_when_artist_empty() {
    let t = row(1, "", "Bare Title");
    assert_eq!(TrackListModel::project(&t).label.as_str(), "Bare Title");
}

#[test]
fn projection_formats_artist_title() {
    let t = row(1, "The Band", "The Song");
    assert_eq!(
        TrackListModel::project(&t).label.as_str(),
        "The Band — The Song"
    );
}

#[test]
fn cached_view_matches_projection_after_replace_all() {
    let model = TrackListModel::new();
    let src = vec![row(1, "A", "X"), row(2, "", "Y"), row(3, "B", "Z")];
    model.replace_all(&src);
    for (i, t) in src.iter().enumerate() {
        let expected = TrackListModel::project(t).label.to_string();
        let actual = model.row_data(i).unwrap().label.to_string();
        assert_eq!(actual, expected, "row {i} cache mismatch");
    }
}

#[test]
fn downcast_via_model_rc_succeeds() {
    // Guards the as_any override — with the default Model::as_any impl this
    // downcast silently returns None and apply_library would never update the list.
    let model_rc = ModelRc::from(TrackListModel::new());
    assert!(model_rc.as_any().downcast_ref::<TrackListModel>().is_some());
}

#[test]
fn rows_carry_number_title_artist_and_time() {
    let view = |duration_ms| {
        TrackListModel::project(&TrackRow {
            number: Some(7),
            duration_ms,
            ..row(1, "The Band", "The Song")
        })
    };
    let v = view(185_999);
    assert_eq!(
        [v.number, v.title, v.artist, v.time],
        ["7", "The Song", "The Band", "3:05"]
    );
    assert_eq!(view(3_665_000).time, "61:05");
}

#[test]
fn a_track_without_a_number_shows_none() {
    let v = TrackListModel::project(&row(1, "The Band", "The Song"));
    assert_eq!(v.number, "");
}
