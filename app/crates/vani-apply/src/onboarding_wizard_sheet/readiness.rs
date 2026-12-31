//! What the Model step says of each configured model: whether it is chosen, and whether its key is there. A key is
//! never read: the store is only asked whether it has one.

use std::collections::BTreeSet;

use vani_kit::model_switch::{AIReadiness, ModelChoices};

/// What this system calls the place the keys are kept in.
pub(super) const KEY_STORE: &str = if cfg!(target_os = "macos") {
    "Keychain"
} else if cfg!(windows) {
    "Credential Manager"
} else {
    "keyring"
};
const LOGIN_KEY_STORE: &str = if cfg!(target_os = "macos") {
    "login Keychain"
} else {
    KEY_STORE
};

/// What the sheet has read so far. No choices means they are being read, or could not be.
pub(super) struct Readings<'a> {
    pub choices: Option<&'a ModelChoices>,
    pub is_loading: bool,
    /// The services the key store has a key for.
    pub stored: &'a BTreeSet<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Badge {
    Ready,
    KeyMissing,
    Optional,
    Checking,
    /// The settings could not be read: neither ready nor missing.
    Unknown,
}

impl Badge {
    pub fn title(self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::KeyMissing => "Key missing",
            Self::Optional => "Optional",
            Self::Checking => "Checking",
            Self::Unknown => "Unknown",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ReadinessCard {
    pub title: &'static str,
    pub subtitle: String,
    pub badge: Badge,
    pub detail: String,
}

fn unread(title: &'static str, r: &Readings) -> ReadinessCard {
    let (subtitle, badge, detail) = if r.is_loading {
        (
            "Checking configuration…",
            Badge::Checking,
            "Reading the model settings.",
        )
    } else {
        (
            "Unavailable",
            Badge::Unknown,
            "The model settings could not be read.",
        )
    };
    ReadinessCard {
        title,
        subtitle: subtitle.to_owned(),
        badge,
        detail: detail.to_owned(),
    }
}

fn key_saved(service: &str) -> String {
    format!("Key saved in {LOGIN_KEY_STORE} ({service}).")
}

/// The first that says something.
fn first<'a>(candidates: impl IntoIterator<Item = Option<&'a str>>) -> &'a str {
    candidates
        .into_iter()
        .flatten()
        .find(|s| !s.is_empty())
        .unwrap_or_default()
}

/// vani's own word that a credential is there, when it says so.
fn vani_says_ready(readiness: Option<&AIReadiness>) -> Option<String> {
    let r = readiness.filter(|r| r.ready)?;
    Some(if r.detail.is_empty() {
        "Credentials available.".to_owned()
    } else {
        r.detail.clone()
    })
}

pub(super) fn decision(r: &Readings) -> ReadinessCard {
    let title = "Decision model";
    let Some(choices) = r.choices else {
        return unread(title, r);
    };
    let d = &choices.decision;
    if d.model.is_empty() {
        return ReadinessCard {
            title,
            subtitle: "Not configured".into(),
            badge: Badge::Optional,
            detail: "Configure a decision model in Settings to enable automated posting triage."
                .into(),
        };
    }
    let choice = choices.active_decision_choice();
    let readiness = d.readiness.as_ref();
    let provider = first([choice.map(|c| c.label.as_str()), Some(d.provider.as_str())]);
    let service = first([
        choice.map(|c| c.keychain_service.as_str()),
        readiness.map(|r| r.keychain_service.as_str()),
    ]);
    let subtitle = format!("{provider} · {}", d.model);
    if r.stored.contains(service) {
        return ReadinessCard {
            title,
            subtitle,
            badge: Badge::Ready,
            detail: key_saved(service),
        };
    }
    if let Some(detail) = vani_says_ready(readiness) {
        return ReadinessCard {
            title,
            subtitle,
            badge: Badge::Ready,
            detail,
        };
    }
    let envs = choice
        .map(|c| &c.key_envs)
        .or(readiness.map(|r| &r.key_envs));
    let envs = envs.map(|e| e.join(" or ")).unwrap_or_default();
    let detail = if !envs.is_empty() && !service.is_empty() {
        format!(
            "Needs {envs} or {LOGIN_KEY_STORE} item {service}. Daemon triage stays disabled without it."
        )
    } else {
        match first([readiness.map(|r| r.detail.as_str())]) {
            "" => format!("API key not found in environment or {LOGIN_KEY_STORE}."),
            said => said.to_owned(),
        }
    };
    ReadinessCard {
        title,
        subtitle,
        badge: Badge::KeyMissing,
        detail,
    }
}

pub(super) fn language(r: &Readings) -> ReadinessCard {
    let title = "Language model";
    let Some(choices) = r.choices else {
        return unread(title, r);
    };
    let llm = &choices.llm;
    if llm.provider.is_empty() || llm.model.is_empty() {
        return ReadinessCard {
            title,
            subtitle: "Not configured".into(),
            badge: Badge::Optional,
            detail: "Configure Claude or Google AI Studio in Settings to enable drafts, diagnostics, and Manvi \
                     autofill."
                .into(),
        };
    }
    let choice = choices.active_llm_provider();
    let readiness = llm.readiness.as_ref();
    let provider = first([
        choice.map(|c| c.label.as_str()),
        Some(llm.provider.as_str()),
    ]);
    let service = first([
        choice.map(|c| c.keychain_service.as_str()),
        readiness.map(|r| r.keychain_service.as_str()),
    ]);
    let subtitle = format!("{provider} · {}", llm.model);
    if r.stored.contains(service) {
        return ReadinessCard {
            title,
            subtitle,
            badge: Badge::Ready,
            detail: key_saved(service),
        };
    }
    if let Some(detail) = vani_says_ready(readiness) {
        return ReadinessCard {
            title,
            subtitle,
            badge: Badge::Ready,
            detail,
        };
    }
    let detail = if llm.provider == "anthropic" {
        "Uses anthropic-account or ANTHROPIC_API_KEY. Pick an account in Settings.".to_owned()
    } else if !service.is_empty() {
        format!("Needs {LOGIN_KEY_STORE} item {service} or provider API key in Settings.")
    } else {
        match first([readiness.map(|r| r.detail.as_str())]) {
            "" => "Credentials missing for the configured language model.".to_owned(),
            said => said.to_owned(),
        }
    };
    ReadinessCard {
        title,
        subtitle,
        badge: Badge::KeyMissing,
        detail,
    }
}

pub(super) fn autofill(r: &Readings) -> ReadinessCard {
    let title = "Autofill";
    let Some(choices) = r.choices else {
        return unread(title, r);
    };
    let af = choices.autofill.as_ref();
    let provider = af.map_or("", |a| a.provider.as_str());
    let label = match provider {
        "" | "claude-code" => "Claude CLI",
        "antigravity" => "Antigravity CLI",
        "manvi" => "Manvi",
        other => other,
    };
    let subtitle = match af.map_or("", |a| a.model.as_str()) {
        "" => label.to_owned(),
        model => format!("{label} · {model}"),
    };
    let service = af.map_or("", |a| a.keychain_service.as_str());
    let has_key = provider == "manvi" && r.stored.contains(service);
    // A vani that says nothing of autofill uses the local CLI login, which needs no key.
    let badge = match af {
        Some(a) if !a.configured => Badge::Optional,
        Some(a) if !a.ready && !has_key => Badge::KeyMissing,
        _ => Badge::Ready,
    };
    let detail = match first([af.map(|a| a.detail.as_str())]) {
        _ if has_key => key_saved(service),
        "" => "Uses your local CLI login.".to_owned(),
        said => said.to_owned(),
    };
    ReadinessCard {
        title,
        subtitle,
        badge,
        detail,
    }
}
