//! Vani's watchlist: the boards it reads, as `vani watchlist` lists, adds and removes them.

use std::collections::HashSet;

use anyhow::bail;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};

use crate::bank_validator::BankError;
use crate::job_applied::MAX_URL_BYTES;
use crate::jobs::{Job, JobsClient, null_as_default};
use crate::vani_process;

/// One board of Vani's watchlist, as `vani watchlist list --json` prints it
/// (docs/EXTENSION_INGEST.md "Saved searches in the app"). Decoded leniently:
/// unknown fields are ignored, and every field but `ats` and `token` may be absent.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct WatchlistEntry {
    pub ats: String,
    pub token: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub company: String,
    pub region: Option<String>,
    pub host: Option<String>,
    pub search: Option<String>,
    pub searches: Option<Vec<String>>,
    pub url: Option<String>,
    pub link_pattern: Option<String>,
}

impl WatchlistEntry {
    /// An entry with only the fields every board has; set the others for one that has them.
    pub fn new(
        ats: impl Into<String>,
        token: impl Into<String>,
        company: impl Into<String>,
    ) -> WatchlistEntry {
        WatchlistEntry {
            ats: ats.into(),
            token: token.into(),
            company: company.into(),
            region: None,
            host: None,
            search: None,
            searches: None,
            url: None,
            link_pattern: None,
        }
    }

    pub fn id(&self) -> String {
        format!(
            "{}/{}/{}/{}",
            self.ats,
            self.token,
            self.host.as_deref().unwrap_or(""),
            self.url.as_deref().unwrap_or("")
        )
    }

    /// Vani's ats codes by name. `pg` is a careers page the user saved from the extension.
    pub(crate) const KINDS: &'static [(&'static str, &'static str)] = &[
        ("gh", "Greenhouse"),
        ("lv", "Lever"),
        ("ab", "Ashby"),
        ("wd", "Workday"),
        ("gm", "Gem"),
        ("sr", "SmartRecruiters"),
        ("ib", "IBM"),
        ("av", "Avature"),
        ("ds", "D. E. Shaw"),
        ("at", "Atlassian"),
        ("mt", "Meta"),
        ("jv", "Jobvite"),
        ("mn", "Manatal"),
        ("oc", "Oracle HCM"),
        ("rp", "Rippling"),
        ("wk", "Workable"),
        ("rc", "Recruitee"),
        ("pp", "Pinpoint"),
        ("bh", "BambooHR"),
        ("ps", "Personio"),
        ("tt", "TikTok"),
        ("tb", "TalentBrew"),
        ("az", "Amazon"),
        ("gg", "Google"),
        ("ap", "Apple"),
        ("ef", "Eightfold"),
        ("jb", "Jibe"),
        ("hm", "Himalayas"),
        ("ro", "Remote OK"),
        ("zr", "ZipRecruiter"),
        ("dc", "Dice"),
        ("ad", "Adzuna"),
        ("fd", "Job feed"),
        ("pg", "Careers page"),
    ];

    /// "Greenhouse", "Careers page", ...; an ats code this app does not know is shown as it came.
    pub fn kind(&self) -> &str {
        Self::KINDS
            .iter()
            .find(|(code, _)| *code == self.ats)
            .map_or(&self.ats, |(_, name)| name)
    }

    pub fn is_page(&self) -> bool {
        self.ats == "pg"
    }

    /// The company, or the token when the entry names none.
    pub fn title(&self) -> &str {
        if self.company.is_empty() {
            &self.token
        } else {
            &self.company
        }
    }

    /// The search terms: `searches` when vani sent them, then the single `search`; blanks and repeats dropped.
    pub fn terms(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        self.searches
            .iter()
            .flatten()
            .chain(&self.search)
            .map(|term| term.trim())
            .filter(|term| !term.is_empty() && seen.insert(*term))
            .map(str::to_owned)
            .collect()
    }

    /// The page to open for a careers-page board: its `url`, only when it is https.
    pub fn open_url(&self) -> Option<String> {
        let url = self.url.as_deref().filter(|u| u.len() <= MAX_URL_BYTES)?;
        Job::http_url(self.is_page().then_some(url)).filter(|u| {
            u.get(..8)
                .is_some_and(|head| head.eq_ignore_ascii_case("https://"))
        })
    }
}

impl JobsClient {
    /// A watchlist of thousands of boards would still be well under this.
    pub(crate) const MAX_WATCHLIST_BYTES: usize = 4 << 20;
    /// The most boards shown; a longer list is refused rather than cut.
    pub(crate) const MAX_WATCHLIST_ENTRIES: usize = 5000;

    fn call_watchlist<T: DeserializeOwned + 'static>(
        &self,
        args: &[&str],
        max_output_bytes: usize,
        too_old: &str,
    ) -> anyhow::Result<T> {
        vani_process::call(
            &self.vani_binary,
            args,
            self.config_path.as_deref(),
            self.state_dir.as_deref(),
            None,
            self.timeout,
            max_output_bytes,
            too_old,
            None,
        )
    }

    /// `vani watchlist list --json`. Fails with vani's own message, never with an empty list.
    pub fn watchlist(&self) -> anyhow::Result<Vec<WatchlistEntry>> {
        let list: WatchlistReply = self.call_watchlist(
            &["watchlist", "list", "--json"],
            Self::MAX_WATCHLIST_BYTES,
            "this vani is too old to list saved searches; rebuild the app",
        )?;
        if list.entries.len() > Self::MAX_WATCHLIST_ENTRIES {
            bail!(BankError::new(
                format!(
                    "vani listed more than {} boards",
                    Self::MAX_WATCHLIST_ENTRIES
                ),
                None
            ));
        }
        Ok(list.entries)
    }

    /// `vani watchlist add --json --ats ... --token ... --company ... [--allow-host]`.
    pub fn add_board(
        &self,
        ats: &str,
        token: &str,
        company: &str,
        allow_host: bool,
    ) -> anyhow::Result<WatchlistEntry> {
        let mut args = vec![
            "watchlist",
            "add",
            "--json",
            "--ats",
            ats,
            "--token",
            token,
            "--company",
            company,
        ];
        if allow_host {
            args.push("--allow-host");
        }
        let reply: WatchlistAddReply = self.call_watchlist(
            &args,
            64 << 10,
            "this vani is too old to add watchlist boards; rebuild the app",
        )?;
        Ok(reply.board)
    }

    /// `vani watchlist remove --json --ats ... --token ...`: the reply names the board it removed.
    pub fn remove_board(&self, ats: &str, token: &str) -> anyhow::Result<WatchlistEntry> {
        let reply: WatchlistRemoveReply = self.call_watchlist(
            &[
                "watchlist",
                "remove",
                "--json",
                "--ats",
                ats,
                "--token",
                token,
            ],
            64 << 10,
            "this vani is too old to remove watchlist boards; rebuild the app",
        )?;
        Ok(reply.removed)
    }
}

/// `watchlist add --json`: the board as saved.
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct WatchlistAddReply {
    pub(crate) board: WatchlistEntry,
}

/// `watchlist remove --json`: the board as it was (`removed` is an object, not a flag), and what became of its postings.
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct WatchlistRemoveReply {
    pub(crate) removed: WatchlistEntry,
}

/// The array vani prints; Go writes an empty list as `null`, which is an empty watchlist, not a failure.
#[derive(Clone, Debug)]
pub(crate) struct WatchlistReply {
    pub(crate) entries: Vec<WatchlistEntry>,
}

impl<'de> Deserialize<'de> for WatchlistReply {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(WatchlistReply {
            entries: null_as_default(deserializer)?,
        })
    }
}

#[cfg(test)]
mod tests;
