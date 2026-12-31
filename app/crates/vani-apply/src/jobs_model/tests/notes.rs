//! A note typed in the detail pane is kept by the model, keyed by job, and saved when the selection
//! moves away by any route (the detail view is rebuilt per job and cannot do it). Drafts are compared with the
//! note vani holds as far as the app knows (read or confirmed, plus the save in flight), not with what the list
//! shows.

use super::*;

fn note_calls(f: &JobsFixture) -> Vec<String> {
    f.calls_to("jobs note")
}

fn note(text: &str) -> Value {
    json!({ "note": text })
}

/// Every note save sleeps `seconds` (after the call is logged) before the reply is read.
fn slow_notes(f: &JobsFixture, seconds: &str) {
    f.hook(
        "\"jobs mark\"|\"jobs note\")",
        &format!(
            " if [ \"$2\" = note ]; then : > \"$d/note.waiting.$4\"; : > \"$d/note.waiting\"; sleep {seconds}; fi;"
        ),
    );
}

/// The next `jobs show` reads its reply at once (a snapshot), waits a second, then prints the snapshot.
fn slow_show(f: &JobsFixture) {
    f.hook(
        "for last; do :; done",
        "; if [ -f \"$d/slowshow\" ]; then rm -f \"$d/slowshow\"; cp \"$d/show-$last.json\" \"$d/show.snap\"; : > \"$d/show.waiting\"; sleep 1; exec cat \"$d/show.snap\"; fi",
    );
    f.put("slowshow", "");
}

fn set_show_note(f: &JobsFixture, key: &str, text: &str) {
    let name = format!("show-{key}.json");
    let mut shown = read_json(&f.path(&name));
    shown["note"] = json!(text);
    f.write(&name, &shown);
}

impl Jobs {
    /// `text` typed for A, which is open and whose save would work.
    async fn typed(f: &JobsFixture, text: &str, cx: &TestAppContext) -> Self {
        let mut jobs = Self::unreconciled(f, cx);
        f.set_write_reply(A, &note(text));
        jobs.refresh().await;
        jobs.select(Some(A));
        jobs.edit(A, text);
        jobs
    }

    async fn saving(&mut self, f: &JobsFixture) {
        self.eventually("a save in flight", |_| f.exists("note.waiting"))
            .await;
    }

    /// Waits until the open posting is shown with this note.
    async fn shown_note(&mut self, text: &str) {
        self.eventually("the detail", |m| {
            m.detail().is_some_and(|d| d.note.as_deref() == Some(text))
        })
        .await;
    }

    async fn first_note_call(&mut self, f: &JobsFixture) -> String {
        self.eventually("the note save", |_| !note_calls(f).is_empty())
            .await;
        note_calls(f).remove(0)
    }
}

// MARK: Every way the selection moves

#[gpui_kit::test]
async fn opening_another_job_saves_the_typed_note(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::typed(&f, "call Tuesday", cx).await;
    jobs.select(Some(B)); // an arrow key and a click both set the selection
    let call = jobs.first_note_call(&f).await;
    assert!(call.contains(A) && call.contains("call Tuesday"), "{call}");
    jobs.eventually("the draft cleared", |m| !m.has_note_drafts())
        .await;
    assert_eq!(note_calls(&f).len(), 1, "{:?}", f.calls());
}

#[gpui_kit::test]
async fn a_multi_selection_saves_the_typed_note(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::typed(&f, "ask about visa-free remote", cx).await;
    jobs.update(|m, cx| m.set_selected_keys([A.to_owned(), B.to_owned()].into(), cx));
    assert!(jobs.first_note_call(&f).await.contains(A));
}

#[gpui_kit::test]
async fn a_changed_view_saves_the_typed_note(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::typed(&f, "applied via referral", cx).await;
    jobs.update(|m, cx| m.set_view(JobView::Saved, cx));
    assert!(jobs.first_note_call(&f).await.contains(A));
}

/// A mark that takes the job out of the view moves the selection; the note goes with it.
#[gpui_kit::test]
async fn a_selection_moved_by_a_mark_saves_the_typed_note(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::typed(&f, "keep for later", cx).await;
    f.set_write_reply(A, &json!({"mark": "hidden"}));
    f.list_without(A);
    jobs.update(|m, cx| m.set_mark(A, Some(JobMark::Hidden), cx))
        .await;
    jobs.refresh().await;
    assert!(jobs.first_note_call(&f).await.contains(A));
}

#[gpui_kit::test]
async fn a_note_typed_back_to_the_saved_text_writes_nothing(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::typed(&f, "scratch", cx).await;
    jobs.edit(A, "  \n "); // back to the saved (empty) note
    assert_eq!(jobs.draft(A), None);
    jobs.select(Some(B));
    jobs.pause(300).await;
    assert!(note_calls(&f).is_empty(), "{:?}", f.calls());
}

#[gpui_kit::test]
async fn an_oversized_draft_is_kept_and_never_sent(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::typed(&f, &"x".repeat(JobsClient::MAX_NOTE_BYTES + 1), cx).await;
    jobs.select(Some(B));
    jobs.pause(300).await;
    assert!(note_calls(&f).is_empty(), "{:?}", f.calls());
    assert!(
        jobs.draft(A).is_some(),
        "the draft is shown again when the job is reopened"
    );
}

#[gpui_kit::test]
async fn a_failed_save_keeps_the_draft_and_says_why(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::typed(&f, "will not stick", cx).await;
    f.remove(&format!("write-{A}.json"));
    jobs.select(Some(B));
    jobs.eventually("the failure", |m| m.action_error().is_some())
        .await;
    assert_eq!(jobs.draft(A).as_deref(), Some("will not stick"));

    f.set_write_reply(A, &note("will not stick"));
    let retry = jobs
        .read(JobsModel::action_retry)
        .expect("a note can be tried again");
    jobs.cx.update(|cx| retry(cx)).await;
    assert_eq!(jobs.draft(A), None);
    assert_eq!(note_calls(&f).len(), 2);
}

#[gpui_kit::test]
async fn committing_twice_at_once_saves_once(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::typed(&f, "once", cx).await;
    let (first, second) = (jobs.commit(A), jobs.commit(A));
    first.await;
    second.await;
    assert_eq!(note_calls(&f).len(), 1, "{:?}", f.calls());
}

// MARK: What counts as a change

/// A draft typed back to the note a save just wrote is no change.
#[gpui_kit::test]
async fn a_draft_equal_to_the_saved_note_is_not_a_change(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    f.list_notes(&[(A, "orig")]);
    let mut jobs = Jobs::typed(&f, "A1", cx).await;
    jobs.commit(A).await;
    jobs.edit(A, "A1");
    assert_eq!(jobs.draft(A), None);
    assert_eq!(note_calls(&f).len(), 1);
}

/// An edit of a known note to blank, once the job has left the list, is a clear and is sent once.
#[gpui_kit::test]
async fn a_clear_after_a_confirmed_save_for_a_job_off_the_list_is_sent(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    f.list_notes(&[(A, "orig")]);
    let mut jobs = Jobs::unreconciled(&f, cx);
    jobs.refresh().await;
    f.set_write_reply(A, &note("A1"));
    jobs.edit(A, "A1");
    jobs.commit(A).await;
    f.list_without(A);
    jobs.refresh().await;
    f.set_write_reply(A, &note(""));
    jobs.edit(A, "   ");
    assert!(jobs.draft(A).is_some());
    jobs.commit(A).await;
    assert_eq!(note_calls(&f).len(), 2, "{:?}", f.calls());
}

/// A blank draft for a job whose note was never read is dropped; text for one is kept.
#[gpui_kit::test]
async fn a_blank_draft_for_an_unread_job_is_dropped_but_text_is_kept(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::unreconciled(&f, cx);
    jobs.edit("ats:never:read", " \n ");
    assert_eq!(jobs.draft("ats:never:read"), None);
    assert!(!jobs.commit("ats:never:read").await);
    assert!(note_calls(&f).is_empty());
    jobs.refresh().await;
    jobs.edit("ats:never:read", "  ");
    assert_eq!(jobs.draft("ats:never:read"), None);
    jobs.edit("ats:never:read", "hello");
    assert_eq!(jobs.draft("ats:never:read").as_deref(), Some("hello"));
}

/// A draft for a job the model knows nothing about (neither on the page nor the detail) must not
/// be written as a blank: that would clear a stored note the app never read.
#[gpui_kit::test]
async fn leaving_an_unread_job_blank_does_not_clear_its_note(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::unreconciled(&f, cx);
    jobs.refresh().await;
    jobs.select(Some("fx:unread:1"));
    jobs.edit("fx:unread:1", "");
    jobs.select(Some(B));
    jobs.pause(500).await;
    assert!(
        note_calls(&f).is_empty(),
        "a clear was sent for a note this app never read: {:?}",
        f.calls()
    );
    assert_eq!(jobs.draft("fx:unread:1"), None);
}

#[gpui_kit::test]
async fn a_known_note_cleared_to_blank_is_sent(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    f.list_notes(&[(A, "keep me")]);
    let mut jobs = Jobs::typed(&f, "   ", cx).await;
    f.set_write_reply(A, &note(""));
    assert!(jobs.draft(A).is_some());
    assert!(jobs.commit(A).await, "{:?}", f.calls());
    assert_eq!(note_calls(&f).len(), 1);
}

/// The owner cleared a known note; a refresh then drops the job from the list. The clear is still owed.
#[gpui_kit::test]
async fn a_cleared_note_for_a_job_refreshed_out_of_the_list_is_still_sent(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    f.list_notes(&[(A, "keep me")]);
    f.set_write_reply(A, &note(""));
    let mut jobs = Jobs::unreconciled(&f, cx);
    jobs.refresh().await;
    jobs.edit(A, "");
    assert!(jobs.draft(A).is_some());
    f.list_without(A);
    jobs.refresh().await;
    jobs.commit(A).await;
    assert_eq!(
        note_calls(&f).len(),
        1,
        "the clear was dropped: {:?} draft={:?}",
        f.calls(),
        jobs.draft(A)
    );
}

#[gpui_kit::test]
async fn a_note_at_exactly_the_byte_limit_saves_and_one_over_does_not(cx: &mut TestAppContext) {
    for character in ["\u{1F600}", "\u{00E9}"] {
        let f = JobsFixture::new();
        let mut jobs = Jobs::unreconciled(&f, cx);
        f.set_write_reply(A, &note("ok"));
        jobs.refresh().await;
        jobs.select(Some(A));
        let exact = character.repeat(JobsClient::MAX_NOTE_BYTES / character.len());
        assert_eq!(exact.len(), JobsClient::MAX_NOTE_BYTES);
        // Trailing whitespace is trimmed before the limit is checked, as save_note trims.
        jobs.edit(A, &format!("{exact}   \n  "));
        assert!(jobs.commit(A).await, "{:?}", f.calls());
        let over = format!("{exact}x");
        jobs.edit(A, &over);
        assert!(!jobs.commit(A).await);
        assert_eq!(
            jobs.draft(A),
            Some(over),
            "the oversized draft stays for the pane"
        );
        assert_eq!(jobs.flush(1.).await, [A]);
        assert_eq!(note_calls(&f).len(), 1, "{:?}", f.calls());
    }
}

#[gpui_kit::test]
async fn a_draft_survives_its_job_being_refreshed_out_of_the_list(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::typed(&f, "still here", cx).await;
    f.list_without(A);
    jobs.refresh().await;
    assert_eq!(
        jobs.draft(A).as_deref(),
        Some("still here"),
        "a refresh never drops a draft"
    );
    jobs.commit(A).await;
    let calls = note_calls(&f);
    assert!(
        calls.len() == 1 && calls[0].contains("still here"),
        "{calls:?}"
    );
}

// MARK: Refreshes meanwhile

#[gpui_kit::test]
async fn a_burst_of_refreshes_ends_on_the_last_list_and_not_loading(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::unreconciled(&f, cx);
    jobs.refresh().await;
    f.list_without(A);
    let burst: Vec<_> = (0..6).map(|_| jobs.refresh()).collect();
    for refresh in burst {
        refresh.await;
    }
    assert!(!jobs.read(JobsModel::loading));
    assert!(!jobs.keys().contains(&A.to_owned()));
    assert_eq!(jobs.error(), None);
    assert_eq!(jobs.read(JobsModel::last_good_load), None);
}

/// Dropping a refresh does not stop it: the next one supersedes it.
#[gpui_kit::test]
async fn a_refresh_nobody_waits_for_leaves_nothing_loading(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::unreconciled(&f, cx);
    jobs.refresh().await;
    f.slow_next_list(None);
    drop(jobs.refresh());
    jobs.eventually("the slow list", |_| f.exists("slow.started"))
        .await;
    jobs.refresh().await; // supersedes (SIGTERM) the slow one
    assert!(!jobs.read(JobsModel::loading));
    assert_eq!(jobs.error(), None);
    assert_eq!(jobs.keys().len(), ROLES.len());
}

/// A mark this app does not know (a newer vani's) is read as none; no write the app makes sends none back.
#[gpui_kit::test]
async fn no_write_path_erases_an_unknown_mark(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut page = read_json(&f.path("list.json"));
    page["jobs"][0]["mark"] = json!("starred");
    page["jobs"][0]["fresh_src"] = json!("guessed");
    f.write("list.json", &page);
    let mut jobs = Jobs::typed(&f, "n", cx).await;
    assert_eq!(jobs.read(|m| m.jobs()[0].mark()), None);
    assert_eq!(jobs.keys().len(), ROLES.len());
    // A note save, and a detail load, send only what they were asked.
    jobs.commit(A).await;
    jobs.update(|m, cx| m.save_note(A, "n", cx)).await;
    assert_eq!(note_calls(&f).len(), 2);
    assert!(f.calls_to("jobs mark").is_empty(), "{:?}", f.calls());
}

// MARK: A save in flight

/// An older save is in flight when the owner reopens the job, types more, and leaves again: the
/// newer draft must still be saved, not dropped because a save of the same job was running.
#[gpui_kit::test]
async fn a_newer_draft_typed_while_a_save_is_in_flight_is_still_saved(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    slow_notes(&f, "1");
    let mut jobs = Jobs::typed(&f, "v1", cx).await;
    jobs.select(Some(B)); // the save of v1 starts and sits in flight
    jobs.saving(&f).await;
    jobs.select(Some(A));
    jobs.edit(A, "v2");
    jobs.select(Some(B)); // a second leave while the first save is still running
    jobs.eventually("v2 saved", |_| {
        note_calls(&f).iter().any(|c| c.contains("v2"))
    })
    .await;
    f.set_write_reply(A, &note("v2"));
    jobs.eventually("the draft cleared", |m| !m.has_note_drafts())
        .await;
}

#[gpui_kit::test]
async fn edits_while_a_save_is_in_flight_store_only_the_latest(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    slow_notes(&f, "1");
    let mut jobs = Jobs::typed(&f, "A1", cx).await;
    let first = jobs.commit(A);
    jobs.saving(&f).await;
    jobs.edit(A, "A2");
    assert!(!jobs.commit(A).await);
    jobs.edit(A, "A3");
    assert!(!jobs.commit(A).await);
    assert!(first.await);
    let calls = note_calls(&f);
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(calls[1].contains("A3"), "{calls:?}");
    assert_eq!(jobs.draft(A), None);
}

#[gpui_kit::test]
async fn a_queued_save_after_a_failed_save_keeps_the_draft_and_shows_the_error(
    cx: &mut TestAppContext,
) {
    let f = JobsFixture::new();
    slow_notes(&f, "1");
    let mut jobs = Jobs::typed(&f, "A1", cx).await;
    let first = jobs.commit(A);
    jobs.saving(&f).await;
    jobs.edit(A, "A2");
    jobs.commit(A).await;
    f.remove(&format!("write-{A}.json")); // both saves now fail
    assert!(!first.await);
    assert!(jobs.action_error().is_some());
    assert_eq!(jobs.draft(A).as_deref(), Some("A2"));
    assert_eq!(
        note_calls(&f).len(),
        2,
        "bounded: one save and one queued retry, no loop: {:?}",
        note_calls(&f)
    );
}

#[gpui_kit::test]
async fn a_queued_save_whose_job_left_the_list_does_not_lose_or_loop(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    slow_notes(&f, "1");
    let mut jobs = Jobs::typed(&f, "A1", cx).await;
    f.set_write_reply(A, &note("A2"));
    let first = jobs.commit(A);
    jobs.saving(&f).await;
    jobs.edit(A, "A2");
    jobs.commit(A).await;
    f.list_without(A);
    jobs.refresh().await;
    first.await;
    jobs.pause(1500).await;
    let calls = note_calls(&f);
    assert!(calls.len() <= 3, "{calls:?}");
    assert!(
        calls.iter().any(|c| c.contains("A2")),
        "the newest draft was lost: {calls:?} {:?}",
        jobs.draft(A)
    );
}

/// The owner types A1, a save starts, then they type the text the note had before: latest wins, sent once.
#[gpui_kit::test]
async fn a_revert_to_the_stored_note_while_a_save_is_in_flight_is_sent_once(
    cx: &mut TestAppContext,
) {
    let f = JobsFixture::new();
    slow_notes(&f, "0.5");
    f.list_notes(&[(A, "OLD")]);
    f.echo_note_writes(A);
    let mut jobs = Jobs::unreconciled(&f, cx);
    jobs.refresh().await;
    jobs.edit(A, "N1");
    let first = jobs.commit(A);
    jobs.saving(&f).await;
    jobs.edit(A, "OLD");
    first.await;
    let stored = jobs.read(|m| m.page_index().by_key[A].note.clone());
    assert_eq!(
        stored.as_deref(),
        Some("OLD"),
        "the owner's last edit was OLD; calls {:?}",
        note_calls(&f)
    );
    jobs.pause(800).await;
    let calls = note_calls(&f);
    assert!(calls.len() == 2 && calls[1].ends_with("OLD"), "{calls:?}");
    jobs.edit(A, "OLD");
    assert_eq!(jobs.draft(A), None);
}

/// A revert queued during a save that then fails: vani still holds the old note, so nothing is sent.
#[gpui_kit::test]
async fn a_queued_revert_when_the_save_fails_sends_nothing_and_keeps_no_draft(
    cx: &mut TestAppContext,
) {
    let f = JobsFixture::new();
    slow_notes(&f, "1");
    f.list_notes(&[(A, "OLD")]);
    let mut jobs = Jobs::typed(&f, "N1", cx).await;
    let first = jobs.commit(A);
    jobs.saving(&f).await;
    jobs.edit(A, "OLD");
    f.remove(&format!("write-{A}.json"));
    first.await;
    assert_eq!(note_calls(&f).len(), 1, "{:?}", note_calls(&f));
    assert_eq!(jobs.draft(A), None);
}

/// Two jobs saving at once keep separate records.
#[gpui_kit::test]
async fn two_jobs_saving_at_once_keep_separate_records(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    slow_notes(&f, "0.6");
    f.list_notes(&[(A, "OA"), (B, "OB")]);
    f.set_write_reply(A, &note("NA"));
    f.set_write_reply(B, &note("NB"));
    let mut jobs = Jobs::unreconciled(&f, cx);
    jobs.refresh().await;
    jobs.edit(A, "NA");
    jobs.edit(B, "NB");
    let (first, second) = (jobs.commit(A), jobs.commit(B));
    let waiting = |key| f.exists(&format!("note.waiting.{key}"));
    jobs.eventually("both in flight", |_| waiting(A) && waiting(B))
        .await;
    jobs.edit(A, "OA"); // an undo (queued)
    jobs.edit(B, "NB"); // the same as in flight (no change)
    first.await;
    second.await;
    jobs.eventually("A reverted", |m| {
        note_calls(&f).len() >= 3 && !m.has_note_drafts()
    })
    .await;
    jobs.pause(800).await;
    let calls = note_calls(&f);
    assert_eq!(calls.len(), 3, "{calls:?}");
    assert_eq!(
        calls.iter().filter(|c| c.contains(B)).count(),
        1,
        "{calls:?}"
    );
}

/// Committed, then the identical text typed again during the save (success): one call, no draft.
#[gpui_kit::test]
async fn identical_text_retyped_during_a_successful_save_sends_once(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    slow_notes(&f, "0.5");
    let mut jobs = Jobs::typed(&f, "A1", cx).await;
    let first = jobs.commit(A);
    jobs.saving(&f).await;
    jobs.edit(A, "A1");
    assert!(!jobs.commit(A).await);
    first.await;
    jobs.pause(700).await;
    assert_eq!(note_calls(&f).len(), 1, "{:?}", note_calls(&f));
    assert_eq!(jobs.draft(A), None);
}

/// A failing save, with the same text typed again during the flight: the draft must not vanish.
#[gpui_kit::test]
async fn retyping_the_text_in_flight_then_a_failed_save_keeps_the_draft(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    slow_notes(&f, "1");
    let mut jobs = Jobs::typed(&f, "A1", cx).await;
    let first = jobs.commit(A);
    jobs.saving(&f).await;
    jobs.edit(A, "A1 x");
    jobs.edit(A, "A1"); // deleted the extra character: the same as in flight
    f.remove(&format!("write-{A}.json"));
    assert!(!first.await);
    assert!(jobs.action_error().is_some());
    assert!(
        jobs.draft(A).is_some(),
        "the save failed and the note text is gone"
    );
    assert_eq!(jobs.flush(2.).await, [A]);
}

/// A failed save, then a successful one: one draft, cleared once, two calls.
#[gpui_kit::test]
async fn a_failed_save_then_a_successful_one(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::unreconciled(&f, cx);
    jobs.refresh().await;
    jobs.edit(A, "N1");
    assert!(!jobs.commit(A).await);
    assert_eq!(jobs.draft(A).as_deref(), Some("N1"));
    f.set_write_reply(A, &note("N1"));
    assert!(jobs.commit(A).await);
    assert_eq!(jobs.draft(A), None);
    assert_eq!(note_calls(&f).len(), 2, "{:?}", note_calls(&f));
    jobs.edit(A, "N1");
    assert_eq!(jobs.draft(A), None);
}

// MARK: Reads that predate a save

/// A list that began before a save and lands after it must not move the confirmed note back.
#[gpui_kit::test]
async fn a_stale_list_landing_after_a_save_keeps_the_confirmed_note(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    f.list_notes(&[(A, "OLD")]);
    f.set_write_reply(A, &note("NEW"));
    let mut jobs = Jobs::unreconciled(&f, cx);
    jobs.refresh().await;
    f.slow_next_list(Some(1.));
    let slow = jobs.update(|m, cx| m.refresh(true, cx));
    jobs.eventually("the slow list", |_| f.exists("slow.started"))
        .await;
    jobs.edit(A, "NEW");
    jobs.commit(A).await;
    slow.await;
    jobs.pause(1300).await;
    jobs.edit(A, "OLD");
    assert!(
        jobs.draft(A).is_some(),
        "undo swallowed: a stale list rewrote the confirmed note"
    );
}

/// A detail read that started before a confirmed save and lands after it must not make the model
/// believe the older note is what vani holds; and the note vani holds, typed again, is no change.
#[gpui_kit::test]
async fn a_stale_detail_read_landing_after_a_save_is_not_believed(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    slow_show(&f);
    set_show_note(&f, A, "OLD");
    f.set_write_reply(A, &note("NEW"));
    let mut jobs = Jobs::unreconciled(&f, cx);
    jobs.select(Some(A)); // starts the slow detail read (its snapshot says OLD)
    jobs.eventually("the detail read", |_| f.exists("show.waiting"))
        .await;
    jobs.edit(A, "NEW");
    assert!(jobs.commit(A).await);
    jobs.shown_note("OLD").await;
    jobs.edit(A, "NEW");
    assert_eq!(
        jobs.draft(A),
        None,
        "a draft equal to the note vani holds stayed open"
    );
    jobs.edit(A, "OLD");
    assert!(
        jobs.draft(A).is_some(),
        "undo to the note before the save was swallowed as no change"
    );
}

/// A detail read that starts after the save ended is learned.
#[gpui_kit::test]
async fn a_detail_read_started_after_the_save_ended_is_learned(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    f.set_write_reply(A, &note("N1"));
    let mut jobs = Jobs::unreconciled(&f, cx);
    jobs.refresh().await;
    jobs.edit(A, "N1");
    assert!(jobs.commit(A).await);
    set_show_note(&f, A, "EXT");
    jobs.select(Some(A));
    jobs.shown_note("EXT").await;
    jobs.edit(A, "EXT");
    assert_eq!(
        jobs.draft(A),
        None,
        "a read that started after the save was not learned"
    );
    jobs.edit(A, "N1");
    assert!(
        jobs.draft(A).is_some(),
        "the old saved note is still believed"
    );
}

/// A read not learned does not leave learning off: the next read of the job is.
#[gpui_kit::test]
async fn a_stale_read_does_not_silence_a_later_one(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    slow_show(&f);
    set_show_note(&f, A, "OLD");
    f.set_write_reply(A, &note("N1"));
    let mut jobs = Jobs::unreconciled(&f, cx);
    jobs.select(Some(A));
    jobs.eventually("the detail read", |_| f.exists("show.waiting"))
        .await;
    jobs.edit(A, "N1");
    jobs.commit(A).await;
    jobs.shown_note("OLD").await;
    set_show_note(&f, A, "EXT");
    jobs.select(Some(B));
    jobs.select(Some(A));
    jobs.shown_note("EXT").await;
    jobs.edit(A, "EXT");
    assert_eq!(
        jobs.draft(A),
        None,
        "learning stayed off after the stale read"
    );
}

/// Two saves back to back with a stale read (it says N1) in flight across the second.
#[gpui_kit::test]
async fn two_saves_back_to_back_with_a_stale_read_between(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    f.set_write_reply(A, &note("N1"));
    let mut jobs = Jobs::unreconciled(&f, cx);
    jobs.refresh().await;
    jobs.edit(A, "N1");
    jobs.commit(A).await;
    slow_show(&f);
    set_show_note(&f, A, "N1");
    jobs.select(Some(A));
    jobs.eventually("the detail read", |_| f.exists("show.waiting"))
        .await;
    f.set_write_reply(A, &note("N2"));
    jobs.edit(A, "N2");
    jobs.commit(A).await;
    jobs.shown_note("N1").await;
    jobs.edit(A, "N2");
    assert_eq!(jobs.draft(A), None);
    jobs.edit(A, "N1");
    assert!(jobs.draft(A).is_some());
}

// MARK: A note cleared elsewhere, or a reader that lags

/// A blank read after a save is neither believed nor ignored: vani's note was cleared by another client, or the
/// reader lags behind the write. So the note typed back and a clear of it are both kept as changes.
#[gpui_kit::test]
async fn a_blank_read_after_a_save_keeps_either_draft_open(cx: &mut TestAppContext) {
    for open_the_detail in [false, true] {
        let f = JobsFixture::new();
        f.list_notes(&[(A, "OLD")]);
        f.set_write_reply(A, &note("N1"));
        let mut jobs = Jobs::unreconciled(&f, cx);
        jobs.refresh().await;
        if open_the_detail {
            jobs.select(Some(A));
            jobs.eventually("the detail", |m| m.detail().is_some())
                .await;
        }
        jobs.edit(A, "N1");
        assert!(jobs.commit(A).await);
        f.list_notes(&[(A, "")]);
        jobs.refresh().await;
        jobs.edit(A, "N1");
        assert!(
            jobs.draft(A).is_some(),
            "a note cleared elsewhere was never learned"
        );
        jobs.edit(A, "");
        assert!(
            jobs.draft(A).is_some(),
            "the lagging list erased the confirmed note"
        );
    }
}

/// A write of another job patches the page again; it must not learn the saved job's row again (which holds
/// the note from the save's own reply) and so end the protection.
#[gpui_kit::test]
async fn another_jobs_mark_does_not_end_the_protection_of_a_saved_note(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    f.list_notes(&[(A, "OLD")]);
    f.set_write_reply(A, &note("N1"));
    f.set_write_reply(B, &json!({"mark": "applied"}));
    let mut jobs = Jobs::unreconciled(&f, cx);
    jobs.refresh().await;
    jobs.edit(A, "N1");
    jobs.commit(A).await;
    jobs.update(|m, cx| m.set_mark(B, Some(JobMark::Applied), cx))
        .await;
    assert_eq!(jobs.action_error(), None);
    f.list_notes(&[(A, "")]);
    jobs.refresh().await;
    jobs.edit(A, "");
    assert!(
        jobs.draft(A).is_some(),
        "another job's write ended the protection"
    );
}

/// The protection ends once a read carries a note: a later clear is learned.
#[gpui_kit::test]
async fn a_clear_after_a_read_with_a_note_is_learned(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    f.set_write_reply(A, &note("N1"));
    let mut jobs = Jobs::unreconciled(&f, cx);
    jobs.refresh().await;
    jobs.edit(A, "N1");
    jobs.commit(A).await;
    f.list_notes(&[(A, "EXT")]);
    jobs.refresh().await;
    f.list_notes(&[]);
    jobs.refresh().await;
    jobs.edit(A, "EXT");
    assert!(
        jobs.draft(A).is_some(),
        "a clear after a read with a note was not learned"
    );
}

/// A note cleared elsewhere, seen through the detail read (jobs show) only.
#[gpui_kit::test]
async fn a_note_cleared_elsewhere_seen_by_the_detail_read_is_learned(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    f.set_write_reply(A, &note("N1"));
    let mut jobs = Jobs::unreconciled(&f, cx);
    jobs.refresh().await;
    jobs.edit(A, "N1");
    jobs.commit(A).await;
    jobs.select(Some(A));
    jobs.eventually("the detail", |m| m.detail().is_some_and(|d| d.key == A))
        .await;
    jobs.select(Some(B));
    jobs.select(Some(A)); // a fresh read: show has no note (cleared elsewhere)
    jobs.eventually("the detail again", |m| {
        m.detail().is_some_and(|d| d.key == A)
    })
    .await;
    jobs.edit(A, "N1");
    assert!(
        jobs.draft(A).is_some(),
        "a note cleared elsewhere and read by the detail was never learned"
    );
}

/// Bookkeeping of a job that left both the page and the detail is forgotten: the protection of its saved
/// note goes with it, so a blank read is then believed.
#[gpui_kit::test]
async fn bookkeeping_is_forgotten_once_the_job_leaves_the_page_and_the_detail(
    cx: &mut TestAppContext,
) {
    let f = JobsFixture::new();
    f.list_notes(&[(A, "OLD")]);
    f.set_write_reply(A, &note("N1"));
    let mut jobs = Jobs::unreconciled(&f, cx);
    jobs.refresh().await;
    jobs.edit(A, "N1");
    jobs.commit(A).await;
    assert_eq!(jobs.draft(A), None);
    f.list_without(A);
    jobs.refresh().await;
    assert!(!jobs.keys().contains(&A.to_owned()));
    assert!(jobs.read(|m| m.notes.save_generation.is_empty() && m.notes.by_save.is_empty()));
    f.list_notes(&[(A, "")]);
    jobs.refresh().await;
    jobs.edit(A, "N1");
    assert!(jobs.draft(A).is_some());
    jobs.edit(A, "");
    assert_eq!(jobs.draft(A), None, "a blank read is believed again");
}

// MARK: Quitting

#[gpui_kit::test]
async fn a_flush_saves_every_open_draft(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    f.set_write_reply(A, &note("one"));
    f.set_write_reply(B, &note("two"));
    let mut jobs = Jobs::unreconciled(&f, cx);
    jobs.refresh().await;
    jobs.edit(A, "one");
    jobs.edit(B, "two");
    assert!(jobs.read(JobsModel::has_note_drafts));
    assert!(jobs.flush(8.).await.is_empty());
    assert!(!jobs.read(JobsModel::has_note_drafts));
    assert_eq!(note_calls(&f).len(), 2);
}

#[gpui_kit::test]
async fn a_flush_with_no_drafts_is_immediate_and_sends_nothing(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::unreconciled(&f, cx);
    jobs.refresh().await;
    let start = Instant::now();
    assert!(jobs.flush(5.).await.is_empty());
    assert!(start.elapsed() < Duration::from_secs(1));
    assert!(note_calls(&f).is_empty());
}

/// A save that outlives the bound is reported unsaved: the draft stays, the flush returns on time.
#[gpui_kit::test]
async fn a_slow_save_is_reported_unsaved_at_the_bound_and_the_draft_stays(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    slow_notes(&f, "3");
    let mut jobs = Jobs::typed(&f, "slow", cx).await;
    let start = Instant::now();
    assert_eq!(jobs.flush(0.4).await, [A]);
    assert!(
        start.elapsed() < Duration::from_millis(2500),
        "the flush must honour its bound"
    );
    assert_eq!(jobs.draft(A).as_deref(), Some("slow"));
}

#[gpui_kit::test]
async fn a_flush_with_no_time_reports_the_draft_and_the_save_still_lands(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    slow_notes(&f, "0.5");
    let mut jobs = Jobs::typed(&f, "x", cx).await;
    assert_eq!(jobs.flush(0.).await, [A]);
    jobs.eventually("the late save", |m| !m.has_note_drafts())
        .await;
    assert_eq!(note_calls(&f).len(), 1);
}

/// The draft a failed save restored is reported, every time.
#[gpui_kit::test]
async fn a_flush_after_a_failed_save_reports_the_restored_draft(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::unreconciled(&f, cx);
    jobs.refresh().await;
    jobs.edit(A, "N1");
    jobs.commit(A).await;
    assert_eq!(jobs.flush(2.).await, [A]);
    assert_eq!(jobs.flush(2.).await, [A]);
}

#[gpui_kit::test]
async fn two_flushes_while_a_save_is_in_flight_both_return_empty(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    slow_notes(&f, "1");
    let mut jobs = Jobs::typed(&f, "A1", cx).await;
    let first = jobs.commit(A);
    jobs.saving(&f).await;
    jobs.edit(A, "A2");
    let (one, two) = (jobs.flush(8.), jobs.flush(8.));
    assert!(one.await.is_empty());
    assert!(two.await.is_empty());
    first.await;
    assert_eq!(note_calls(&f).len(), 2, "{:?}", note_calls(&f));
    assert_eq!(jobs.draft(A), None);
}

#[gpui_kit::test]
async fn a_draft_edited_during_the_flush_is_reported(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    slow_notes(&f, "1");
    let mut jobs = Jobs::typed(&f, "A1", cx).await;
    let flush = jobs.flush(8.);
    jobs.saving(&f).await;
    jobs.edit(A, "A2");
    assert_eq!(
        flush.await,
        [A],
        "A2 was typed during the flush and is unsaved"
    );
    assert_eq!(jobs.draft(A).as_deref(), Some("A2"));
}

/// Selection moving during a flush neither drops nor sends a draft twice.
#[gpui_kit::test]
async fn selection_changes_during_a_flush_lose_nothing(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    slow_notes(&f, "0.4");
    f.set_write_reply(B, &note("NB"));
    let mut jobs = Jobs::typed(&f, "NA", cx).await;
    jobs.edit(B, "NB");
    let flush = jobs.flush(8.);
    jobs.saving(&f).await;
    jobs.select(Some(B));
    jobs.select(None);
    assert!(flush.await.is_empty());
    assert_eq!(note_calls(&f).len(), 2, "{:?}", note_calls(&f));
}
