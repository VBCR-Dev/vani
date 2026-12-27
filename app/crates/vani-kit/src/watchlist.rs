//! Vani's watchlist: the boards it reads, as `vani watchlist` lists, adds and removes them.

use serde::{Deserialize, Deserializer};

use crate::jobs::{JobsClient, null_as_default};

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
        todo!()
    }

    /// The page to open for a careers-page board: its `url`, only when it is https.
    pub fn open_url(&self) -> Option<String> {
        todo!()
    }
}

impl JobsClient {
    /// A watchlist of thousands of boards would still be well under this.
    pub(crate) const MAX_WATCHLIST_BYTES: usize = 4 << 20;
    /// The most boards shown; a longer list is refused rather than cut.
    pub(crate) const MAX_WATCHLIST_ENTRIES: usize = 5000;

    /// `vani watchlist list --json`. Fails with vani's own message, never with an empty list.
    pub fn watchlist(&self) -> anyhow::Result<Vec<WatchlistEntry>> {
        todo!()
    }

    /// `vani watchlist add --json --ats ... --token ... --company ... [--allow-host]`.
    pub fn add_board(
        &self,
        ats: &str,
        token: &str,
        company: &str,
        allow_host: bool,
    ) -> anyhow::Result<WatchlistEntry> {
        let _ = (ats, token, company, allow_host);
        todo!()
    }

    /// `vani watchlist remove --json --ats ... --token ...`: the reply names the board it removed.
    pub fn remove_board(&self, ats: &str, token: &str) -> anyhow::Result<WatchlistEntry> {
        let _ = (ats, token);
        todo!()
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
