//! Ports `CompanyLogoImagesTests.swift`, and draws each piece.
//!
//! Left out: `testMainThreadTimeFor1000RowsAcrossOver512UniqueLogos`, which times AppKit's own image reader against
//! the cache; that a thousand rows over 600 icons all hit is asserted here without a clock.

use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Context, Render, TestAppContext};
use vani_kit::jobs::JobSort;

use super::*;
use crate::jobs_fixture::{eventually, wait_for_processes};
use crate::test_app::{TestApp, act, shows};

/// A PNG of one colour, uncompressed inside.
pub(crate) fn png(width: u32, height: u32) -> Vec<u8> {
    fn crc(bytes: &[u8]) -> u32 {
        !bytes.iter().fold(!0_u32, |crc, b| {
            (0..8).fold(crc ^ u32::from(*b), |c, _| {
                if c & 1 == 1 {
                    (c >> 1) ^ 0xedb8_8320
                } else {
                    c >> 1
                }
            })
        })
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        let body = [kind.as_slice(), data].concat();
        out.extend(&body);
        out.extend(crc(&body).to_be_bytes());
    }
    let row: Vec<u8> = std::iter::once(0)
        .chain((0..width).flat_map(|_| [51, 128, 204, 255]))
        .collect();
    let raw = row.repeat(height as usize);
    let (mut a, mut b) = (1_u32, 0_u32);
    for byte in &raw {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    let mut zlib = vec![0x78, 0x01];
    let blocks = raw.chunks(0xffff).count();
    for (i, block) in raw.chunks(0xffff).enumerate() {
        zlib.push(u8::from(i + 1 == blocks));
        zlib.extend((block.len() as u16).to_le_bytes());
        zlib.extend((!(block.len() as u16)).to_le_bytes());
        zlib.extend(block);
    }
    zlib.extend(((b << 16) | a).to_be_bytes());
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let head = [
        &width.to_be_bytes()[..],
        &height.to_be_bytes()[..],
        &[8, 6, 0, 0, 0],
    ]
    .concat();
    chunk(&mut out, b"IHDR", &head);
    chunk(&mut out, b"IDAT", &zlib);
    chunk(&mut out, b"IEND", &[]);
    out
}

/// An ICO of PNGs of these sizes.
fn ico(sizes: &[u8]) -> Vec<u8> {
    let images: Vec<_> = sizes
        .iter()
        .map(|s| png(u32::from(*s), u32::from(*s)))
        .collect();
    let mut out = vec![0, 0, 1, 0, sizes.len() as u8, 0];
    let mut at = 6 + 16 * sizes.len();
    for (size, image) in sizes.iter().zip(&images) {
        out.extend([*size, *size, 0, 0, 1, 0, 32, 0]);
        out.extend((image.len() as u32).to_le_bytes());
        out.extend((at as u32).to_le_bytes());
        at += image.len();
    }
    out.extend(images.concat());
    out
}

fn write(folder: &Path, name: &str, bytes: &[u8]) -> String {
    let path = folder.join(name);
    std::fs::write(&path, bytes).unwrap();
    path.to_str().unwrap().to_owned()
}

type Calls = Arc<Mutex<HashMap<String, usize>>>;

/// The real decoder, counted by path.
fn counted(calls: &Calls) -> CompanyLogoImagesDecoder {
    let calls = Arc::clone(calls);
    Arc::new(move |path, svg| {
        *calls.lock().unwrap().entry(path.to_owned()).or_default() += 1;
        CompanyLogoImages::decode_image(path, svg)
    })
}

fn lookup(path: &str, cx: &mut TestAppContext) -> CompanyLogoImagesLookup {
    cx.update(|cx| CompanyLogoImages::cached_image(path, cx))
}

async fn load(path: &str, cx: &mut TestAppContext) -> Option<Arc<RenderImage>> {
    cx.update(|cx| CompanyLogoImages::load(path, cx)).await
}

fn reset(max: usize, decoder: CompanyLogoImagesDecoder, cx: &mut TestAppContext) {
    wait_for_processes(cx);
    cx.update(|cx| CompanyLogoImages::reset(max, decoder, cx));
}

const MAX: usize = CompanyLogoImages::DEFAULT_MAX_ENTRIES;

#[gpui_kit::test]
fn a_lookup_never_reads_the_disk(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = write(dir.path(), "acme.png", &png(32, 32));
    let calls = Calls::default();
    reset(MAX, counted(&calls), cx);
    assert!(matches!(
        lookup(&path, cx),
        CompanyLogoImagesLookup::Uncached
    ));
    cx.run_until_parked();
    assert!(calls.lock().unwrap().is_empty());
    assert_eq!(cx.update(CompanyLogoImages::count), 0);
}

#[gpui_kit::test]
async fn a_load_decodes_off_the_ui_thread_and_is_kept(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = write(dir.path(), "stripe.png", &png(32, 24));
    let (calls, here) = (Calls::default(), std::thread::current().id());
    let decode = counted(&calls);
    let on_ui = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&on_ui);
    let watched: CompanyLogoImagesDecoder = Arc::new(move |path, svg| {
        seen.fetch_add(
            usize::from(std::thread::current().id() == here),
            Ordering::SeqCst,
        );
        decode(path, svg)
    });
    reset(MAX, watched, cx);

    let loaded = load(&path, cx).await.expect("the icon");
    assert_eq!((loaded.size(0).width.0, loaded.size(0).height.0), (32, 24));
    assert_eq!(
        on_ui.load(Ordering::SeqCst),
        0,
        "the disk read and the decode must be off the UI thread"
    );
    let CompanyLogoImagesLookup::Hit(cached) = lookup(&path, cx) else {
        panic!("not kept")
    };
    assert!(Arc::ptr_eq(&cached, &loaded));
    assert!(Arc::ptr_eq(&load(&path, cx).await.unwrap(), &loaded));
    assert_eq!(
        calls.lock().unwrap()[&path],
        1,
        "a second load must not decode again"
    );
}

#[gpui_kit::test]
async fn loads_of_one_path_at_once_read_it_once(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = write(dir.path(), "linear.png", &png(32, 32));
    let calls = Calls::default();
    let decode = counted(&calls);
    let slow: CompanyLogoImagesDecoder = Arc::new(move |path, svg| {
        std::thread::sleep(Duration::from_millis(50));
        decode(path, svg)
    });
    reset(MAX, slow, cx);
    let loads: Vec<_> = (0..16)
        .map(|_| cx.update(|cx| CompanyLogoImages::load(&path, cx)))
        .collect();
    let mut images = Vec::new();
    for load in loads {
        images.push(load.await.expect("the icon"));
    }
    assert_eq!(calls.lock().unwrap()[&path], 1);
    assert!(images.iter().all(|i| Arc::ptr_eq(i, &images[0])));
}

#[gpui_kit::test]
async fn a_missing_or_broken_file_is_remembered(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let whole = png(32, 32);
    let paths = [
        dir.path()
            .join("does-not-exist.png")
            .to_str()
            .unwrap()
            .to_owned(),
        write(dir.path(), "corrupt.png", b"not a valid png"),
        write(dir.path(), "empty.png", b""),
        write(dir.path(), "cut.png", &whole[..whole.len() / 2]),
        write(
            dir.path(),
            "page.svg",
            b"<svg xmlns='http://www.w3.org/2000/svg'/>",
        ),
        write(dir.path(), "no-sizes.ico", &ico(&[])),
        dir.path().to_str().unwrap().to_owned(),
    ];
    let calls = Calls::default();
    reset(MAX, counted(&calls), cx);
    for path in &paths {
        assert!(
            matches!(lookup(path, cx), CompanyLogoImagesLookup::Uncached),
            "{path}"
        );
        for _ in 0..2 {
            assert!(load(path, cx).await.is_none(), "{path}");
        }
        assert!(
            matches!(lookup(path, cx), CompanyLogoImagesLookup::Missing),
            "{path}"
        );
        assert_eq!(calls.lock().unwrap()[path], 1, "{path}");
    }
}

#[gpui_kit::test]
async fn an_icon_too_large_to_be_vanis_is_not_read(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut bytes = png(8, 8);
    bytes.resize((CompanyLogoImages::MAX_FILE_BYTES + 1) as usize, 0);
    let path = write(dir.path(), "huge.png", &bytes);
    reset(MAX, Arc::new(CompanyLogoImages::decode_image), cx);
    assert!(load(&path, cx).await.is_none());
}

#[gpui_kit::test]
async fn an_ico_gives_its_largest_size(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = write(dir.path(), "favicon.ico", &ico(&[16, 48, 32]));
    reset(MAX, Arc::new(CompanyLogoImages::decode_image), cx);
    assert_eq!(load(&path, cx).await.expect("the icon").size(0).width.0, 48);
}

#[gpui_kit::test]
async fn only_the_least_recently_used_icon_is_dropped(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let paths = ["1", "2", "3", "4"].map(|n| write(dir.path(), n, &png(32, 32)));
    reset(3, Arc::new(CompanyLogoImages::decode_image), cx);
    for path in &paths[..3] {
        assert!(load(path, cx).await.is_some());
    }
    assert_eq!(cx.update(CompanyLogoImages::count), 3);
    // The first is used again, so the second is now the oldest.
    assert!(matches!(
        lookup(&paths[0], cx),
        CompanyLogoImagesLookup::Hit(_)
    ));
    assert!(load(&paths[3], cx).await.is_some());
    assert_eq!(cx.update(CompanyLogoImages::count), 3);
    assert!(matches!(
        lookup(&paths[1], cx),
        CompanyLogoImagesLookup::Uncached
    ));
    for kept in [0, 2, 3] {
        assert!(
            matches!(lookup(&paths[kept], cx), CompanyLogoImagesLookup::Hit(_)),
            "{kept}"
        );
    }
}

#[gpui_kit::test]
async fn a_thousand_rows_over_six_hundred_icons_all_hit(cx: &mut TestAppContext) {
    const { assert!(CompanyLogoImages::DEFAULT_MAX_ENTRIES == 1024) };
    let image = {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), "one.png", &png(8, 8));
        reset(MAX, Arc::new(CompanyLogoImages::decode_image), cx);
        load(&path, cx).await.unwrap()
    };
    reset(MAX, Arc::new(move |_, _| Some(Arc::clone(&image))), cx);
    let rows: Vec<_> = (0..1000).map(|i| format!("logo-{}", i % 600)).collect();
    let loads: Vec<_> = rows
        .iter()
        .map(|path| cx.update(|cx| CompanyLogoImages::load(path, cx)))
        .collect();
    for load in loads {
        assert!(load.await.is_some());
    }
    assert_eq!(cx.update(CompanyLogoImages::count), 600);
    assert!(
        rows.iter()
            .all(|path| matches!(lookup(path, cx), CompanyLogoImagesLookup::Hit(_)))
    );
}

/// What a reset forgot does not come back when its read ends.
#[gpui_kit::test]
async fn a_read_from_before_a_reset_lands_nowhere(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = write(dir.path(), "old.png", &png(8, 8));
    reset(MAX, Arc::new(CompanyLogoImages::decode_image), cx);
    drop(cx.update(|cx| CompanyLogoImages::load(&path, cx)));
    reset(MAX, Arc::new(|_, _| None), cx);
    assert!(load("other", cx).await.is_none());
    crate::jobs_fixture::pause(cx, 50).await;
    assert_eq!(cx.update(CompanyLogoImages::count), 1);
}

/// Every piece at once, over a job that has all of what they show.
struct Pieces {
    logo: String,
    scrolled: usize,
}

impl Render for Pieces {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        let score = JobScore::for_row(&job(), JobSort::Priority).unwrap();
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .gap_2()
            .child(Chip::new("Closed", SemanticTone::Problem).help("chip", "No longer listed"))
            .child(CompanyAvatar::new(
                "Acme Robotics",
                Some(self.logo.clone()),
                34.,
            ))
            .child(CompanyAvatar::new("Zed", None, 34.))
            .child(ScoreBadge { score })
            .child(StatePill::new(
                IconName::Hourglass,
                "12 awaiting triage",
                SemanticTone::Warning,
            ))
            .child(JobBadge {
                mark: Some(JobMark::Saved),
            })
            .child(JobBadge { mark: None })
            .child(TriageNowButton { waiting: 12 })
            .children(
                [-5., 0., 40., 72., 900., f64::NAN]
                    .map(|value| div().h(px(6.)).child(ScoreBar { value })),
            )
            .child(BackToTopButton::new("top", true, move |_, cx| {
                this.update(cx, |t, _| t.scrolled += 1)
            }))
            .child(BackToTopButton::new("not-shown", false, |_, _| {}))
    }
}

fn job() -> Job {
    let mut job = Job::new("fx:a:1", "Acme", "Engineer", "ranked");
    job.priority = Some(71.6);
    job
}

const STATUS: &str = r#"{"version":1,"generated_at":"2026-10-20T00:00:00Z","state_dir":"/s","config":{"ok":true,"boards":1},"ledger":{"ok":true,"exists":true,"path":"/l","total":0,"by_status":{}},"last_run":{"ok":true,"state":"ok","started_at":"2026-10-14T08:30:00Z","finished_at":"2026-10-14T08:35:00Z"},"schedule":{"ok":true,"daily_at":"08:30","timezone":"UTC"},"backends":{"ok":true,"day":"2026-10-20","items":[]},"decide":{"ok":true,"local_configured":false,"lappi_configured":false}}"#;

#[gpui_kit::test]
async fn the_pieces_draw_and_the_icon_replaces_its_monogram(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    std::fs::write(app.path("logo.png"), png(64, 64)).unwrap();
    let logo = app.path("logo.png").to_str().unwrap().to_owned();
    let path = logo.clone();
    let (window, view) = app
        .window((600., 700.), cx, move |_, cx| {
            gpui_kit::AppContext::new(cx, |_| Pieces { logo, scrolled: 0 })
        })
        .await;
    assert!(shows(window, "jobs.triage_now", cx));
    assert!(shows(window, "top", cx));
    assert!(!shows(window, "not-shown", cx));
    eventually(cx, "the icon", |cx| {
        matches!(
            CompanyLogoImages::cached_image(&path, cx),
            CompanyLogoImagesLookup::Hit(_)
        )
    })
    .await;
    act(window, cx, |window, cx| window.click("top", cx));
    view.read_with(cx, |v, _| assert_eq!(v.scrolled, 1));

    // No status was read, so a run cannot start and is not offered.
    act(window, cx, |window, cx| window.click("jobs.triage_now", cx));
    app.models
        .pipeline
        .read_with(cx, |m, _| assert!(m.run_sheet().is_none()));

    crate::jobs_fixture::script(&app.path("vani"), &format!("#!/bin/sh\necho '{STATUS}'\n"));
    let read = app.models.pipeline.update(cx, |m, cx| m.refresh(true, cx));
    read.await;
    view.update(cx, |_, cx| cx.notify());
    // Triage now proposes the backlog and shows Pipeline, where Start Run is still to be pressed.
    act(window, cx, |_, _| {});
    act(window, cx, |window, cx| window.click("jobs.triage_now", cx));
    app.models.pipeline.read_with(cx, |m, _| {
        assert_eq!(
            m.run_sheet().map(|s| s.source),
            Some(RunSheetSource::TriageNow)
        );
        assert!(!m.starting_run());
    });
    app.models
        .app
        .read_with(cx, |m, _| assert_eq!(m.pane(), Pane::Pipeline));
}

#[test]
fn tones_follow_the_reading() {
    let mut job = job();
    assert_eq!(fit_tone(&job), SemanticTone::Neutral);
    job.triage = Some([("role_fit".to_owned(), "adjacent".to_owned())].into());
    assert_eq!(fit_tone(&job), SemanticTone::Accent);
    let states = [
        (RetriageRowState::Queued, SemanticTone::Neutral),
        (RetriageRowState::Done { changed: true }, SemanticTone::Info),
        (
            RetriageRowState::Done { changed: false },
            SemanticTone::Accent,
        ),
        (RetriageRowState::Failed("no".into()), SemanticTone::Warning),
        (RetriageRowState::NotAsked, SemanticTone::Neutral),
    ];
    for (state, tone) in states {
        assert_eq!(batch_tone(&state), tone, "{state:?}");
    }
}

#[test]
fn a_bar_never_leaves_its_track() {
    let fractions = [f64::NEG_INFINITY, -1., 0., 50., 100., 1e9, f64::NAN]
        .map(|value| ScoreBar { value }.fraction());
    assert_eq!(fractions, [0., 0., 0., 0.5, 1., 1., 0.]);
}

#[test]
fn the_details_are_copied_as_plain_lines() {
    let mut job = job();
    job.location = Some("Austin, TX".into());
    job.url = Some("https://boards.example.com/acme/1".into());
    job.description = Some("**Build** things.\n<b>Now</b>".into());
    let text = job_details_text(&job, None);
    assert!(
        text.starts_with("Engineer at Acme\nAustin, TX\nhttps://boards.example.com/acme/1\n\n"),
        "{text}"
    );
    assert!(
        text.ends_with("**Build** things.\n<b>Now</b>"),
        "the posting's text is not changed: {text}"
    );
    assert!(job_details_text(&job, Some("The whole posting.")).ends_with("\n\nThe whole posting."));
    let bare = Job::new("k", "", "Engineer", "ranked");
    assert_eq!(job_details_text(&bare, None), "Engineer");
}
