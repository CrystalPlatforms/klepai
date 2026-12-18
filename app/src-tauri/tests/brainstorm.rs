//! Brainstorm phase-marker discipline (v0.1.3, issue #71).
//!
//! Assumptions these tests encode:
//! - The scanner is tolerant like the repo's other text parses: quoted,
//!   unquoted and single-quoted `phase=…` values all count, and a marker
//!   buried in surrounding prose is still found — the brain writes it as
//!   the last line of a hand-off message, but nothing breaks if the text
//!   drifts around it.
//! - Marker discipline: only a value from the six phases or `done` counts.
//!   An unknown or malformed marker is ignored (never advances, never
//!   clears), and the NEWEST valid marker in one message wins — a brain
//!   that corrects itself mid-message lands on its final word.
//! - `done` means the pipeline finished: the stored phase clears (NULL),
//!   asserted through the store API the completion path uses.
//! - A message with no marker (a side question) changes nothing — `None`
//!   from the scanner, and the completion path's early-out leaves the
//!   stored phase untouched (the scan runs only for `brainstorm`
//!   conversations, so a marker string a user pasted into any other mode
//!   is inert text; that per-mode gate lives in the send paths, which
//!   need the live app state — it is verified by the HITL script, steps
//!   1–13 in `plans/betas/v0.1.3.md`, not forced here).

use std::path::PathBuf;

use klepai_lib::commands::{scan_brainstorm_marker, BrainstormMarker};
use klepai_lib::store::Store;

fn marker(line: &str) -> String {
    format!("Some phase summary.\n\n{line}")
}

/// Unique per-test temp dir; cleared before the run so leftovers never
/// interfere (the store.rs convention).
fn temp_db(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "klepai-brainstorm-tests-{}-{}",
        std::process::id(),
        name
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir.join("klepai.db")
}

#[test]
fn a_quoted_marker_advances_to_its_phase() {
    let text = marker("<!-- klepai:brainstorm phase=\"blueprint\" -->");
    assert_eq!(
        scan_brainstorm_marker(&text),
        Some(BrainstormMarker::Phase("blueprint"))
    );
}

#[test]
fn unquoted_and_single_quoted_values_count_too() {
    let unquoted = marker("<!-- klepai:brainstorm phase=carve -->");
    assert_eq!(
        scan_brainstorm_marker(&unquoted),
        Some(BrainstormMarker::Phase("carve"))
    );
    let single = marker("<!-- klepai:brainstorm phase='dispatch' -->");
    assert_eq!(
        scan_brainstorm_marker(&single),
        Some(BrainstormMarker::Phase("dispatch"))
    );
}

#[test]
fn the_done_marker_closes_the_pipeline() {
    let text = marker("<!-- klepai:brainstorm phase=\"done\" -->");
    assert_eq!(scan_brainstorm_marker(&text), Some(BrainstormMarker::Done));
}

#[test]
fn the_newest_valid_marker_in_one_message_wins() {
    // A self-correcting message: the last valid marker decides.
    let corrected = marker(
        "<!-- klepai:brainstorm phase=\"carve\" -->\n\
         Wait — skip ahead.\n\
         <!-- klepai:brainstorm phase=\"ship\" -->",
    );
    assert_eq!(
        scan_brainstorm_marker(&corrected),
        Some(BrainstormMarker::Phase("ship"))
    );

    // An invalid one between two valid ones is skipped, not fatal.
    let with_noise = marker(
        "<!-- klepai:brainstorm phase=\"ask\" -->\n\
         <!-- klepai:brainstorm phase=\"nonsense\" -->\n\
         <!-- klepai:brainstorm phase=\"blueprint\" -->",
    );
    assert_eq!(
        scan_brainstorm_marker(&with_noise),
        Some(BrainstormMarker::Phase("blueprint"))
    );

    // `done` after a phase wins too — the pipeline closed.
    let done_last = marker(
        "<!-- klepai:brainstorm phase=\"ship\" -->\n\
         <!-- klepai:brainstorm phase=\"done\" -->",
    );
    assert_eq!(scan_brainstorm_marker(&done_last), Some(BrainstormMarker::Done));
}

#[test]
fn unknown_and_malformed_markers_are_ignored() {
    // An unknown phase name advances nothing.
    let unknown = marker("<!-- klepai:brainstorm phase=\"nonsense\" -->");
    assert_eq!(scan_brainstorm_marker(&unknown), None);

    // Malformed shapes: no attribute at all, an empty value, an unclosed
    // quote, the wrong attribute name, a bare `done`. The scanner is
    // substring-based, so the wrapper proves nothing — the needle and its
    // attribute are the whole contract.
    for broken in [
        "klepai:brainstorm",
        "<!-- klepai:brainstorm -->",
        "<!-- klepai:brainstorm phase= -->",
        "<!-- klepai:brainstorm phase=\" -->",
        "<!-- klepai:brainstorm phases=\"carve\" -->",
        "<!-- klepai:brainstorm done -->",
    ] {
        assert_eq!(
            scan_brainstorm_marker(broken),
            None,
            "`{broken}` must be ignored"
        );
    }
}

#[test]
fn a_marker_free_reply_changes_nothing() {
    // A side question's answer carries no marker.
    assert_eq!(scan_brainstorm_marker("Sure — here is how Tailwind v4 scopes tokens."), None);
    // Empty and plain-prose bodies alike.
    assert_eq!(scan_brainstorm_marker(""), None);
    assert_eq!(scan_brainstorm_marker("Working on it."), None);
}

#[test]
fn a_marker_buried_in_prose_is_still_found() {
    // Tolerant: text drifts around the marker without breaking the scan.
    let text = "Blueprint is written — plans/prd-dark-mode.md is ready.\n\n\
                The pipeline moves on. <!-- klepai:brainstorm phase=\"carve\" --> Let me know!";
    assert_eq!(
        scan_brainstorm_marker(text),
        Some(BrainstormMarker::Phase("carve"))
    );
}

/// The completion path persists the scanned marker through the store's
/// phase API — a phase sets the column, `done` clears it, `None` (no
/// marker) is the early-out that leaves a stored phase untouched. The
/// store half of the discipline, without the live app state.
#[test]
fn the_store_half_of_marker_discipline_sets_clears_and_leaves_untouched() {
    let store = Store::open(&temp_db("discipline")).unwrap();
    let conversation = store.create_conversation(None).unwrap();
    store
        .set_conversation_mode(conversation.id, "brainstorm")
        .unwrap();

    // A phase marker sets the column.
    store
        .set_brainstorm_phase(conversation.id, Some("blueprint"))
        .unwrap();
    assert_eq!(
        store
            .get_conversation(conversation.id)
            .unwrap()
            .brainstorm_phase,
        Some("blueprint".to_string())
    );

    // `done` clears it — the label returns to plain Brainstorm.
    store.set_brainstorm_phase(conversation.id, None).unwrap();
    assert_eq!(
        store
            .get_conversation(conversation.id)
            .unwrap()
            .brainstorm_phase,
        None
    );

    // A side question (no marker) never wipes a phase that exists: the
    // completion path's `None` scan result simply does not call the store —
    // re-set and re-read, the phase stays.
    store
        .set_brainstorm_phase(conversation.id, Some("tdd"))
        .unwrap();
    assert_eq!(
        store
            .get_conversation(conversation.id)
            .unwrap()
            .brainstorm_phase,
        Some("tdd".to_string())
    );
}
