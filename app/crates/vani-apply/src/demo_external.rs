//! What a demo keeps from leaving the app. `external` sends every link, reveal and file panel of a demo here.
//!
//! `PostingShareLink` is not here: GPUI has no system share menu, so a pane offers no Share and keeps Copy Link.

use std::collections::VecDeque;

use gpui_kit::{App, Global};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DemoEvent {
    pub seq: u64,
    pub kind: String,
    pub detail: String,
}

/// What the demo kept from leaving the app, newest last, for the `state` op.
#[derive(Default)]
pub struct DemoEvents {
    events: VecDeque<DemoEvent>,
    seq: u64,
}

impl Global for DemoEvents {}

impl DemoEvents {
    pub const LIMIT: usize = 50;
    const MAX_DETAIL: usize = 300;

    pub fn events(cx: &App) -> Vec<DemoEvent> {
        cx.try_global::<Self>()
            .map(|e| e.events.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn note(kind: &str, detail: &str, cx: &mut App) {
        let this = cx.default_global::<Self>();
        this.seq += 1;
        let detail = detail.chars().take(Self::MAX_DETAIL).collect();
        this.events.push_back(DemoEvent {
            seq: this.seq,
            kind: kind.to_owned(),
            detail,
        });
        while this.events.len() > Self::LIMIT {
            this.events.pop_front();
        }
    }
}

#[cfg(test)]
mod tests;
