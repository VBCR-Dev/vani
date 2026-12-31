use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{App, Context, Entity};
use time::OffsetDateTime;
use vani_kit::agent;
use vani_kit::bank;
use vani_kit::bank_store::{self, ActivityEntry, ActivityEntryEvent, BankStore, Source};
use vani_kit::cover_binding;
use vani_kit::cover_letter::{CoverLetterClient, CoverLetterClientOutcome};
use vani_kit::cover_store::CoverStore;
use vani_kit::jobs::Job;
use vani_kit::resume_binding::ResumeBindingTargets;

use crate::feedback_coordinator::FeedbackCoordinator;
use crate::model_work::{SavePanel, announce, blocking, run};

/// Build, Use, Export and Delete for one posting's cover letter, on the Resume card. Build saves a version.
/// Use is what the extension may fetch. The log records an event and a count, never the text.
pub struct CoverLetterModel {
    client: Option<Rc<dyn Fn(&App) -> CoverLetterClient>>,
    bank_store: Rc<dyn Fn(&App) -> Option<Arc<BankStore>>>,
    save_panel: SavePanel,
    status: String,
    status_key: Option<String>,
    status_is_warning: bool,
    busy: bool,
    pub feedback: Option<Entity<FeedbackCoordinator>>,
}

struct UseStatus {
    message: String,
    is_warning: bool,
}

impl UseStatus {
    fn warning(message: &str) -> Self {
        Self {
            message: message.to_owned(),
            is_warning: true,
        }
    }
}

impl CoverLetterModel {
    pub fn new(
        client: Option<Rc<dyn Fn(&App) -> CoverLetterClient>>,
        bank_store: Rc<dyn Fn(&App) -> Option<Arc<BankStore>>>,
        save_panel: SavePanel,
        feedback: Option<Entity<FeedbackCoordinator>>,
    ) -> Self {
        Self {
            client,
            bank_store,
            save_panel,
            status: String::new(),
            status_key: None,
            status_is_warning: false,
            busy: false,
            feedback,
        }
    }

    pub fn status(&self) -> &str {
        &self.status
    }

    pub fn status_key(&self) -> Option<&str> {
        self.status_key.as_deref()
    }

    pub fn status_is_warning(&self) -> bool {
        self.status_is_warning
    }

    pub fn busy(&self) -> bool {
        self.busy
    }

    pub fn available(&self) -> bool {
        self.client.is_some()
    }

    fn update_status(&mut self, message: &str, warning: Option<bool>, cx: &mut Context<Self>) {
        if let Some(warning) = warning {
            self.status_is_warning = warning;
        }
        self.status = message.to_owned();
        announce(self.feedback.as_ref(), message, cx);
        cx.notify();
    }

    fn ended(&mut self, status: &UseStatus, cx: &mut Context<Self>) {
        self.busy = false;
        self.update_status(&status.message, Some(status.is_warning), cx);
    }

    pub fn build(&mut self, job: &Job, cx: &mut Context<Self>) {
        let Some(make) = self.client.clone().filter(|_| !self.busy) else {
            return;
        };
        self.busy = true;
        self.status_key = Some(job.key.clone());
        self.update_status("Building the letter…", Some(false), cx);
        let (key, letter) = (job.key.clone(), make(cx));
        let work = blocking(cx, move || letter.build(&key));
        run(cx, async move |this, cx| {
            let status = match work.await {
                CoverLetterClientOutcome::Success(saved) if saved.pdf => UseStatus {
                    message: format!("Saved v{}.", saved.version),
                    is_warning: false,
                },
                CoverLetterClientOutcome::Success(saved) => UseStatus::warning(&format!(
                    "Saved the text of v{}. The PDF could not be drawn.",
                    saved.version
                )),
                CoverLetterClientOutcome::Failure { message, .. } => {
                    UseStatus::warning(&agent::sentence(&message))
                }
            };
            let _ = this.update(cx, |m, cx| m.ended(&status, cx));
        });
    }

    /// The child run, the file reads, the letter store write and the activity log all take locks or
    /// block on IO, so they run together off the main thread; only the status is set here.
    pub fn r#use(&mut self, job: &Job, cx: &mut Context<Self>) {
        let Some(make) = self.client.clone().filter(|_| !self.busy) else {
            return;
        };
        self.busy = true;
        self.status_key = Some(job.key.clone());
        self.update_status("Using the letter…", Some(false), cx);
        let targets = cover_binding::targets(job.url.as_deref(), job.apply_url.as_deref());
        let (key, letter, store) = (job.key.clone(), make(cx), (self.bank_store)(cx));
        let work = blocking(cx, move || {
            use_letter(&key, &targets, &letter, store.as_deref())
        });
        run(cx, async move |this, cx| {
            let status = work.await;
            let _ = this.update(cx, |m, cx| m.ended(&status, cx));
        });
    }

    /// Export the stored cover letter (PDF if available, else plain text) via a save panel.
    pub fn export(&mut self, job: &Job, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(store) = (self.bank_store)(cx) else {
            self.update_status("The cover letter store is unavailable.", None, cx);
            return;
        };
        self.busy = true;
        cx.notify();
        let key = job.key.clone();
        let work = blocking(cx, move || letters(&store).get(&key));
        run(cx, async move |this, cx| {
            let fetched = work.await;
            let asked = this.update(cx, |m, cx| {
                m.busy = false;
                cx.notify();
                match fetched {
                    Err(e) => m.update_status(&agent::sentence(&e.message), None, cx),
                    Ok(None) => {
                        m.update_status("No stored cover letter to export for this job.", None, cx)
                    }
                    Ok(Some((entry, pdf, body))) => {
                        let (name, data) = match pdf {
                            Some(pdf) => (entry.name, pdf),
                            None => ("Cover_Letter.txt".to_owned(), body.into_bytes()),
                        };
                        return Some((Rc::clone(&m.save_panel), name, data));
                    }
                }
                None
            });
            let Ok(Some((panel, name, data))) = asked else {
                return;
            };
            let Some(dest) = cx.update(|cx| panel(&name, cx)).await else {
                return;
            };
            let written = cx
                .update(|cx| blocking(cx, move || write_export(&data, dest)))
                .await;
            let _ = this.update(cx, |m, cx| m.update_status(&written, None, cx));
        });
    }

    /// Delete the stored cover letter for `job` from the App Group cover store.
    pub fn delete(&mut self, job: &Job, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(store) = (self.bank_store)(cx) else {
            self.update_status("The cover letter store is unavailable.", None, cx);
            return;
        };
        self.busy = true;
        self.update_status("Deleting the letter…", None, cx);
        let key = job.key.clone();
        let work = blocking(cx, move || delete_letter(&key, &store));
        run(cx, async move |this, cx| {
            let message = work.await;
            let _ = this.update(cx, |m, cx| {
                m.busy = false;
                m.update_status(&message, None, cx);
            });
        });
    }
}

fn letters(store: &BankStore) -> CoverStore {
    CoverStore::new(
        store.directory.join("letters"),
        CoverStore::DEFAULT_LOCK_WAIT,
    )
}

/// Writes an exported letter (0600) and says how that went.
fn write_export(data: &[u8], dest: PathBuf) -> String {
    match bank_store::atomic_write(data, &dest, "the letter") {
        Ok(()) => format!(
            "Exported {}.",
            dest.file_name().unwrap_or_default().to_string_lossy()
        ),
        Err(e) => agent::sentence(&e.to_string()),
    }
}

fn delete_letter(key: &str, store: &BankStore) -> String {
    match letters(store).delete(key) {
        Ok(true) => {
            let at = bank::iso_now(OffsetDateTime::now_utc());
            let counts = [("letters".to_owned(), 1)].into();
            let entry = ActivityEntry::new(
                at,
                Source::App,
                ActivityEntryEvent::Delete,
                None,
                Some(counts),
            );
            let _ = store.log(&entry);
            "Deleted the stored cover letter for this job.".to_owned()
        }
        Ok(false) => "No stored cover letter to delete for this job.".to_owned(),
        Err(e) => agent::sentence(&e.message),
    }
}

/// Blocks. Returns the status line and whether it warns about a refusal, skip, or partial failure.
fn use_letter(
    key: &str,
    targets: &ResumeBindingTargets,
    letter: &CoverLetterClient,
    store: Option<&BankStore>,
) -> UseStatus {
    if targets.keys.is_empty() {
        let none = "This job has no http(s) address a browser cover letter can be saved under.";
        let why = targets.skipped.first().map_or(none, String::as_str);
        return UseStatus::warning(&agent::sentence(why));
    }
    let used = match letter.r#use(key) {
        CoverLetterClientOutcome::Success(used) => used,
        CoverLetterClientOutcome::Failure { message, .. } => {
            return UseStatus::warning(&agent::sentence(&message));
        }
    };
    let text = letter.read_allowed(&used.text_path, CoverStore::MAX_TEXT_BYTES);
    let pdf = used
        .pdf_path
        .as_deref()
        .and_then(|p| letter.read_allowed(p, CoverStore::MAX_BYTES));
    let Some(store) = store else {
        return UseStatus::warning(
            "The letter was marked used, but this app cannot hand it to the browser.",
        );
    };
    let Some(body) = text
        .and_then(|t| String::from_utf8(t).ok())
        .filter(|b| !b.is_empty())
    else {
        return UseStatus::warning("The used letter could not be read.");
    };
    let (name, letters) = (cover_binding::DEFAULT_NAME, letters(store));
    let bound = cover_binding::bind_used(
        name,
        pdf.as_deref(),
        &body,
        targets,
        &letters,
        Some(store),
        Source::App,
    );
    match bound {
        Ok(outcome) => UseStatus {
            message: cover_binding::note(&outcome, targets, used.version),
            is_warning: !outcome.failures.is_empty() || !targets.skipped.is_empty(),
        },
        Err(e) => UseStatus::warning(&agent::sentence(&e.message)),
    }
}

#[cfg(test)]
mod tests;
