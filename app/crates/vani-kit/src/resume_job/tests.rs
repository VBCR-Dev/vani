//! Ports `ResumeJobTests.swift`: `vani jobs resume build`, then `use` only when the build is usable, then the
//! PDF read from the store and checked. A fake `vani` answers from files and records every argv, so the tests
//! say what was asked, what was not asked, and what reached the reply. Neutral names and bytes only.
//!
//! Left to the modules they are about: the job table, `AgentJobs`' request bound and the activity log line
//! (`agent`, `native_protocol`).

use std::fs;
use std::path::PathBuf;

use serde_json::json;
use tempfile::TempDir;

use super::*;

const KEY: &str = "greenhouse:acme:4012";

/// A 64-hex folder name, as the store's sha256(key).
fn folder() -> String {
    "ab".repeat(32)
}

fn pdf(size: usize) -> Vec<u8> {
    let (head, tail) = (b"%PDF-1.4\n%neutral test file\n", b"\n%%EOF\n");
    let mut out = head.to_vec();
    out.resize(size.saturating_sub(tail.len()).max(head.len()), b' ');
    out.extend(tail);
    out
}

/// A state folder, a fake vani and the files it answers from.
struct Fixture {
    dir: TempDir,
}

impl Fixture {
    /// The state folder, with `pdf` stored as `version` when given.
    fn new(pdf: Option<&[u8]>, version: i64) -> Self {
        let f = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        let path = f.pdf_path(version);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        if let Some(pdf) = pdf {
            fs::write(path, pdf).unwrap();
        }
        f
    }

    fn state(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn pdf_path(&self, version: i64) -> PathBuf {
        self.state()
            .join(format!("resumes/{}/v{version}.pdf", folder()))
    }

    /// `read_resume_pdf` of `path`, for version 1 of a store in this state folder.
    fn read(&self, path: &str, sha256: &str) -> Result<Vec<u8>, String> {
        DraftRunner::read_resume_pdf(path, 1, sha256, self.state().to_str()).map_err(|r| r.code)
    }
}

// MARK: what is usable

#[test]
fn only_a_fitted_current_version_with_a_pdf_is_usable() {
    let of = |v: Value| DraftRunner::not_usable(v.as_object().unwrap()).map(|r| r.0);
    let built = |fit: &str, eligibility: &str, path: Value| json!({"checks": {"fit": fit, "eligibility": eligibility}, "pdf_path": path});
    assert_eq!(of(built("passed", "current", "/x".into())), None);
    assert_eq!(of(built("soft", "current", "/x".into())), None);
    for fit in ["failed", "not_run", "could_not_run", ""] {
        assert_eq!(of(built(fit, "current", "/x".into())), Some("fit"), "{fit}");
    }
    assert_eq!(of(built("passed", "stale", "/x".into())), Some("stale"));
    assert_eq!(
        of(built("passed", "unknown", "/x".into())),
        Some("unchecked")
    );
    assert_eq!(
        of(built("passed", "current", Value::Null)),
        Some("not_usable")
    );
    assert_eq!(
        of(built("passed", "current", "".into())),
        Some("not_usable")
    );
    assert_eq!(
        of(json!({"version": 1, "pdf_path": "/x"})),
        Some("fit"),
        "a missing checks block is not usable"
    );
    assert_eq!(
        of(json!({"checks": "passed", "pdf_path": "/x"})),
        Some("fit")
    );
}

#[test]
fn a_refusal_keeps_the_version_it_already_names() {
    let named = json!({"error": "x", "version": 7})
        .as_object()
        .unwrap()
        .clone();
    assert_eq!(DraftRunner::tagged(named, 2)["version"], 7);
    assert_eq!(DraftRunner::tagged(Map::new(), 2)["version"], 2);
}

// MARK: the PDF

#[test]
fn the_pdf_at_the_cap_is_read_and_one_byte_more_is_refused() {
    let at_cap = pdf(ResumeStore::MAX_BYTES);
    assert_eq!(at_cap.len(), ResumeStore::MAX_BYTES);
    let f = Fixture::new(Some(&at_cap), 1);
    let path = f.pdf_path(1);
    let path = path.to_str().unwrap();
    let sha = ResumeStore::hex(&at_cap);
    assert_eq!(f.read(path, &sha).as_deref(), Ok(at_cap.as_slice()));
    assert_eq!(
        f.read(path, &sha.to_uppercase()).as_deref(),
        Ok(at_cap.as_slice())
    );
    let over = pdf(ResumeStore::MAX_BYTES + 1);
    fs::write(path, &over).unwrap();
    assert_eq!(
        f.read(path, &ResumeStore::hex(&over)),
        Err("too_large".into())
    );
}

#[test]
fn a_sha_mismatch_or_a_file_that_is_no_pdf_is_refused() {
    let bytes = pdf(0);
    let f = Fixture::new(Some(&bytes), 1);
    let path = f.pdf_path(1);
    let path = path.to_str().unwrap();
    assert_eq!(
        f.read(path, &ResumeStore::hex(b"another file")),
        Err("damaged".into())
    );
    // The recorded hash is right, but the file changed after `use` vouched for it.
    fs::write(path, [&bytes[..], b"x"].concat()).unwrap();
    assert_eq!(
        f.read(path, &ResumeStore::hex(&bytes)),
        Err("damaged".into())
    );
    let html = b"<html>not a pdf</html>";
    fs::write(path, html).unwrap();
    assert_eq!(f.read(path, &ResumeStore::hex(html)), Err("damaged".into()));
    fs::remove_file(path).unwrap();
    assert_eq!(
        f.read(path, &ResumeStore::hex(html)),
        Err("not_found".into())
    );
}

#[test]
fn only_the_stores_own_file_for_this_version_is_read() {
    let bytes = pdf(0);
    let sha = ResumeStore::hex(&bytes);
    let f = Fixture::new(Some(&bytes), 1);
    let store = f.state().join("resumes");
    let folder = folder();
    let put = |path: PathBuf| {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, &bytes).unwrap();
        path.to_str().unwrap().to_owned()
    };
    let good = f.pdf_path(1).to_str().unwrap().to_owned();
    let within = |rest: String| format!("{}/{rest}", store.display());
    let mut paths = vec![
        (format!("relative/resumes/{folder}/v1.pdf"), "bad_reply"),
        (put(f.dir.path().join("elsewhere.pdf")), "bad_reply"),
        (within(format!("{folder}/../{folder}/v1.pdf")), "bad_reply"),
        (within(format!("./{folder}/v1.pdf")), "bad_reply"),
        (within(format!("{folder}/v9.pdf")), "bad_reply"),
        (put(store.join("short/v1.pdf")), "bad_reply"),
        (
            put(f
                .dir
                .path()
                .join(format!("other-state/resumes/{folder}/v1.pdf"))),
            "bad_reply",
        ),
        (format!("{good}\0"), "bad_reply"),
        ("/etc/hosts".into(), "bad_reply"),
        (String::new(), "bad_reply"),
    ];
    let link = "cd".repeat(32);
    fs::create_dir_all(store.join(&link)).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&good, store.join(&link).join("v1.pdf")).unwrap();
        paths.push((within(format!("{link}/v1.pdf")), "not_found"));
        assert!(
            open_no_follow(&store.join(&link).join("v1.pdf")).is_err(),
            "nor through a link put there after the check"
        );
    }
    fs::create_dir_all(store.join("ef".repeat(32)).join("v1.pdf")).unwrap();
    paths.push((within(format!("{}/v1.pdf", "ef".repeat(32))), "not_found"));
    for (path, code) in paths {
        assert_eq!(f.read(&path, &sha), Err(code.into()), "{path:?}");
    }
    assert_eq!(f.read(&good, &sha).as_deref(), Ok(bytes.as_slice()));
    // The app's Settings left the folder to vani's default: the store's shape still holds.
    assert!(DraftRunner::read_resume_pdf(&good, 1, &sha, None).is_ok());
    let elsewhere = f.dir.path().join("elsewhere.pdf");
    assert!(DraftRunner::read_resume_pdf(elsewhere.to_str().unwrap(), 1, &sha, None).is_err());
}

// MARK: with a fake vani

#[cfg(unix)]
mod with_a_fake_vani {
    use super::*;
    use crate::agent::JobKind;
    use crate::draft_settings::base64_decode;
    use crate::drafting::DraftRunnerOptions;
    use crate::resume_studio::tests::{
        FAKE_CONFIG_MODELS, FakeLauncher, anthropic_config, install_script,
    };

    impl Fixture {
        fn vani(&self) -> PathBuf {
            self.dir.path().join("vani")
        }

        /// Install the fake vani. `build` and `used` are the JSON it prints for each step (none: that step must never run).
        fn install(&self, build: Option<Value>, used: Option<Value>) {
            let never = json!({"error": "this step must not run", "code": "bad_request"});
            for (name, reply) in [("build.json", build), ("use.json", used)] {
                fs::write(
                    self.dir.path().join(name),
                    reply.unwrap_or_else(|| never.clone()).to_string(),
                )
                .unwrap();
            }
            let d = self.dir.path().display();
            let script = format!(
                r#"#!/bin/sh
{FAKE_CONFIG_MODELS}
echo "$@" >> '{d}/argv.log'
printf '%s|%s|%s|%s\n' "$3" "$VANI_JARVIS_BINARY" "$VANI_JARVIS_ROOT" "$VANI_JARVIS_BANK$VANI_JARVIS_SOCKET" >> '{d}/env.log'
[ "$1 $2" = "jobs resume" ] || {{ echo '{{"error":"wrong subcommand","code":"bad_request"}}'; exit 1; }}
case "$3" in
  build) cat '{d}/build.json' ;;
  use) cat '{d}/use.json' ;;
  *) echo '{{"error":"wrong step","code":"bad_request"}}'; exit 1 ;;
esac
"#
            );
            install_script(&self.vani(), &script);
        }

        fn lines(&self, name: &str) -> Vec<String> {
            fs::read_to_string(self.dir.path().join(name))
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect()
        }

        /// Every `vani` argument list the job ran.
        fn argv(&self) -> Vec<String> {
            self.lines("argv.log")
        }

        /// `vani jobs resume build`'s reply (a version record plus `pdf_path`).
        fn built(&self, version: i64) -> Value {
            json!({
                "version": version, "source": "tailored", "pages": 2, "reason": "", "notes": ["one orphan line"], "current_moved": true,
                "checks": {"fit": "passed", "eligibility": "current", "lint": "passed", "figures": "verified"},
                "pdf_path": self.pdf_path(version),
            })
        }

        /// `vani jobs resume use`'s reply.
        fn used(&self, pdf: &[u8], version: i64) -> Value {
            json!({"key": KEY, "version": version, "pdf_path": self.pdf_path(version), "name": "Resume_Acme.pdf", "pdf_sha256": ResumeStore::hex(pdf)})
        }

        fn runner(&self, options: DraftRunnerOptions) -> DraftRunner {
            DraftRunner::new(
                self.vani(),
                DraftRunnerOptions {
                    state_dir: self.state().to_str().map(str::to_owned),
                    ..options
                },
            )
        }

        fn run(&self) -> Value {
            run(
                &self.runner(DraftRunnerOptions::default()),
                &json!({"key": KEY}).to_string(),
            )
        }
    }

    fn run(r: &DraftRunner, request: &str) -> Value {
        serde_json::from_slice(&r.run_job(JobKind::ResumeJob, request.as_bytes())).unwrap()
    }

    #[test]
    fn a_build_then_a_use_gives_the_stateless_reply_shape_with_the_key_and_version() {
        let bytes = pdf(0);
        let f = Fixture::new(Some(&bytes), 1);
        f.install(Some(f.built(1)), Some(f.used(&bytes, 1)));
        let reply = f.run();
        assert_eq!(
            f.argv(),
            [
                format!("jobs resume build --json {KEY}"),
                format!("jobs resume use --json {KEY} v1")
            ],
            "build, then use of exactly that version"
        );
        assert_eq!(
            base64_decode(reply["pdf"].as_str().unwrap()).unwrap(),
            bytes
        );
        let mut rest = reply.clone();
        rest.as_object_mut().unwrap().remove("pdf");
        assert_eq!(
            rest,
            json!({"name": "Resume_Acme.pdf", "bytes": bytes.len(), "key": KEY, "version": 1, "pages": 2, "selection": "tailored", "notes": ["one orphan line"]}),
            "an empty reason is not sent"
        );
    }

    #[test]
    fn a_soft_fit_and_a_base_fallback_are_usable() {
        let bytes = pdf(ResumeStore::MAX_BYTES);
        let f = Fixture::new(Some(&bytes), 4);
        let mut built = f.built(4);
        built["checks"]["fit"] = "soft".into();
        built["source"] = "base".into();
        built["reason"] = "the model's answer was not usable".into();
        f.install(Some(built), Some(f.used(&bytes, 4)));
        let reply = f.run();
        assert_eq!(reply["version"], 4, "{:?}", reply["error"]);
        assert_eq!(
            reply["selection"], "base",
            "the reply says it is the base resume, as the stateless build does"
        );
        assert_eq!(reply["reason"], "the model's answer was not usable");
        assert!(
            reply.to_string().len() < JobKind::ResumeJob.max_reply_bytes(),
            "the capped PDF's reply fits the agent's reply cap"
        );
    }

    #[test]
    fn use_is_never_asked_for_a_version_that_is_not_usable() {
        for (field, value, code) in [
            ("fit", "failed", "fit"),
            ("eligibility", "stale", "stale"),
            ("eligibility", "unknown", "unchecked"),
        ] {
            let f = Fixture::new(Some(&pdf(0)), 3);
            let mut built = f.built(3);
            built["checks"][field] = value.into();
            f.install(Some(built), None);
            let reply = f.run();
            assert_eq!(reply["code"], code, "{reply}");
            assert_eq!(
                reply["version"], 3,
                "the saved version is named: the build was paid for"
            );
            assert!(reply.get("pdf").is_none());
            assert_eq!(f.argv().len(), 1, "use was not asked for");
        }
    }

    #[test]
    fn a_build_that_names_no_version_is_refused() {
        for version in [
            Value::Null,
            0.into(),
            (-1).into(),
            1.5.into(),
            "1".into(),
            true.into(),
        ] {
            let f = Fixture::new(None, 1);
            let mut built = f.built(1);
            built["version"] = version.clone();
            f.install(Some(built), None);
            assert_eq!(f.run()["code"], "bad_reply", "{version}");
            assert_eq!(f.argv().len(), 1);
        }
    }

    #[test]
    fn vanis_refusals_pass_through_naming_the_version_a_use_concerns() {
        for code in [
            "busy",
            "no_model",
            "kb_changed",
            "unknown_key",
            "bad_request",
            "timeout",
        ] {
            let f = Fixture::new(None, 1);
            f.install(Some(json!({"error": "plain words", "code": code})), None);
            assert_eq!(
                f.run(),
                json!({"error": "plain words", "code": code}),
                "no version was saved, so none is named"
            );
            assert_eq!(f.argv().len(), 1, "{code}: use was not asked for");
        }
        for code in ["stale", "unchecked", "not_usable", "damaged", "timeout"] {
            let f = Fixture::new(Some(&pdf(0)), 2);
            f.install(
                Some(f.built(2)),
                Some(json!({"error": "plain words", "code": code})),
            );
            assert_eq!(
                f.run(),
                json!({"error": "plain words", "code": code, "version": 2})
            );
            assert_eq!(f.argv()[1], format!("jobs resume use --json {KEY} v2"));
        }
    }

    #[test]
    fn vani_saying_nothing_useful_is_a_provider_error_not_a_pass() {
        let f = Fixture::new(None, 1);
        install_script(&f.vani(), "#!/bin/sh\necho 'not json'\nexit 3\n");
        let reply = f.run();
        assert_eq!(reply["code"], "provider");
        assert!(
            reply["error"].as_str().unwrap().contains("exited 3"),
            "{reply}"
        );
        let missing = DraftRunner::new("/nonexistent/vani", DraftRunnerOptions::default());
        assert_eq!(
            run(&missing, &json!({"key": KEY}).to_string())["code"],
            "config"
        );
    }

    #[test]
    fn an_unreadable_use_reply_is_refused() {
        let bytes = pdf(0);
        let f = Fixture::new(Some(&bytes), 1);
        for (field, value) in [
            ("version", 2.into()),
            ("name", "R.docx".into()),
            ("pdf_sha256", "zz".into()),
            ("pdf_sha256", Value::Null),
            ("pdf_path", Value::Null),
            ("pdf_path", "/etc/hosts".into()),
        ] {
            let mut used = f.used(&bytes, 1);
            used[field] = value;
            f.install(Some(f.built(1)), Some(used));
            let reply = f.run();
            assert_eq!(reply["code"], "bad_reply", "{field}: {reply}");
            assert_eq!(reply["version"], 1);
            assert!(reply.get("pdf").is_none());
        }
    }

    #[test]
    fn the_request_is_a_posting_key_and_nothing_else() {
        let f = Fixture::new(None, 1);
        f.install(None, None);
        let r = f.runner(DraftRunnerOptions::default());
        let long = json!({"key": format!("{}:x", "k".repeat(600))}).to_string();
        for body in [
            "{}",
            r#"{"key":""}"#,
            r#"{"key":"nocolon"}"#,
            r#"{"key":"-rf:x"}"#,
            r#"{"key":"a b:c"}"#,
            r#"{"key":"a:b\n"}"#,
            r#"{"key":5}"#,
            r#"{"key":"greenhouse:acme:4012","header":{"name":"Test Applicant"}}"#,
            r#"{"key":"greenhouse:acme:4012","job":{}}"#,
            "[]",
            "not json",
            "",
            &long,
        ] {
            assert_eq!(run(&r, body)["code"], "bad_request", "{body}");
        }
        assert!(f.argv().is_empty(), "vani never ran for a bad request");
    }

    #[test]
    fn the_model_key_is_for_the_build_only_never_the_use() {
        let bytes = pdf(0);
        let f = Fixture::new(Some(&bytes), 1);
        f.install(Some(f.built(1)), Some(f.used(&bytes, 1)));
        let cfg = anthropic_config(f.dir.path());
        let options = |launcher: PathBuf| DraftRunnerOptions {
            config_path: Some(cfg.clone()),
            keys: DraftRunnerKeySource::AnthropicAccount(Some(launcher)),
            ..Default::default()
        };
        let launcher = FakeLauncher::new();
        let request = json!({"key": KEY}).to_string();
        let reply = run(&f.runner(options(launcher.path())), &request);
        assert!(reply.get("error").is_none(), "{reply}");
        assert_eq!(f.argv().len(), 2);
        // The launcher's file holds its last start: the build's. The use never went through it.
        let vani = f.vani();
        assert_eq!(
            launcher.recorded().unwrap().1,
            [
                "exec",
                "--",
                vani.to_str().unwrap(),
                "jobs",
                "resume",
                "build",
                "--json",
                KEY
            ]
        );
        let missing = run(
            &f.runner(options("/nonexistent/anthropic-account".into())),
            &request,
        );
        assert_eq!(
            missing["code"], "account",
            "a missing launcher refuses the build, as it does a draft"
        );
        assert_eq!(f.argv().len(), 2, "and nothing was run");
    }

    #[test]
    fn the_build_gets_jarvis_and_a_broken_one_refuses_it() {
        use crate::contacts::{JarvisLocation, JarvisLocationState};
        let bytes = pdf(0);
        let f = Fixture::new(Some(&bytes), 1);
        f.install(Some(f.built(1)), Some(f.used(&bytes, 1)));
        let request = json!({"key": KEY}).to_string();
        let with = |jarvis| {
            f.runner(DraftRunnerOptions {
                jarvis,
                ..Default::default()
            })
        };
        let jarvis = JarvisLocation {
            socket: "/j/run/jarvis.sock".into(),
            binary: "/j/bin/jarvis".into(),
            root: "/j".into(),
            bank: "/j/bank".into(),
        };
        let ok = run(&with(JarvisLocationState::Configured(jarvis)), &request);
        assert!(ok.get("error").is_none(), "{ok}");
        assert_eq!(
            f.lines("env.log"),
            ["build|/j/bin/jarvis|/j|/j/bank/j/run/jarvis.sock", "use|||"]
        );
        let refused = run(
            &with(JarvisLocationState::Broken(
                "jarvis executable is missing".into(),
            )),
            &request,
        );
        assert_eq!(refused["code"], "unavailable");
        assert_eq!(
            f.argv().len(),
            2,
            "broken Jarvis must refuse before spawning vani jobs resume build"
        );
    }
}
