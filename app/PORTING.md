# Porting Vani Apply from Swift to Rust

The app under `macos/` (SwiftUI, AppKit) is being ported to `app/`: GPUI through `gpui-kit`, one code base
for macOS, Linux and Windows. The Go engine (`vani`), the browser extension and every file format stay as
they are. Until the Rust app has been checked on a Mac, `macos/` is the shipped app and the reference: when
the two disagree, Swift is right.

## Layout

| Crate | Ports |
|---|---|
| `vani-kit` | `Sources/VaniApplyKit`, one module per file: `JobsServe.swift` is `jobs_serve` |
| `vani-apply` | `Sources/VaniApply`, the windows |
| `vani-apply-host` | the browser's native messaging host |
| `vani-apply-agent` | the background agent that runs `vani` jobs for the browsers |
| `vani-schedule-agent` | the login item that keeps `vani daemon` running |

## Names

Names are mechanical, so a caller can be written before its callee: types keep their Swift name; functions,
fields, enum-free constants and modules become `snake_case` / `SCREAMING_SNAKE_CASE`; enum cases become
`CamelCase` variants. A nested type `Outer.Inner` is `OuterInner`. An `init(...)` is `new(...)`, or
`from_x(...)` when there are several. Argument labels are dropped; defaulted arguments are written out at the
call, or an options struct is used when there are more than three. A caseless `enum` used as a namespace
becomes free functions in the module. An extension's members live with the type they extend.

## Types

| Swift | Rust |
|---|---|
| `Data` | `Vec<u8>` / `&[u8]` |
| file `URL` | `PathBuf` / `&Path` |
| web `URL` | `String`, parsed with `url` where Swift inspects it |
| `Date` | `time::OffsetDateTime` |
| `TimeInterval` | `std::time::Duration`, or `f64` seconds in wire types |
| `Int` | `i64`; `usize` for counts and indexes |
| `throws` (one error type) | `Result<T, ThatError>`; the type implements `std::error::Error` |
| `throws` (several) | `anyhow::Result<T>`, so `user_facing_error` can downcast |
| injected closure | `Arc<dyn Fn(..) -> .. + Send + Sync>` |
| `final class @unchecked Sendable` + `NSLock` | struct holding `Mutex`, shared as `Arc` |
| `String.count` / `prefix(n)` | grapheme clusters (`unicode-segmentation`), as Swift counts |
| `utf8.count`, `utf16.count` | `len()`, `encode_utf16().count()` |

`vani-kit` is synchronous and starts no async runtime; the app calls it from GPUI's background executor.

## Rules that must survive the port

- **Wire and disk formats are contracts.** The bank, covers, résumés, settings, logs and every native message
  must be readable by the Swift app and the extension, and the reverse. Keep field names, optionality, limits,
  unknown-key tolerance, and the difference between absent and null.
- **Decoding is as strict and as lenient as Swift's.** An unknown enum value that Swift keeps, keep; a number
  Swift refuses (a float for an integer, out of range), refuse.
- **Every bound stays**: timeouts, byte caps, retries, queue lengths, file modes (0600/0700), `O_NOFOLLOW`.
- **A check that could not run never looks like a pass.** `None`/`Unknown`/an error, not a default.
- **Keys never reach argv, a log, stdin or a file**; children get a built environment, never this process's.
- **User-visible words stay the same**, except where they name a Mac-only thing on another system.
- Carry over the comments that say *why*. Do not narrate the port.
- No `unwrap`/`expect` on input, I/O or a wire reply; a poisoned lock is recovered, not propagated.
- No new dependency beyond the workspace's list without a line saying why in the workspace manifest.

## Platforms

Anything that differs by system sits behind one function in the module that owns it, with `#[cfg]` inside.

| | macOS | Linux | Windows |
|---|---|---|---|
| Vani config, state | as Go's `pathsFor` (`internal/config/config.go`) | same | same |
| Bank (`app_group`) | the App Group container, as Swift | `$XDG_DATA_HOME/vani/apply` | `%LocalAppData%\Vani\apply` |
| Keys | login Keychain, same service and account | Secret Service | Credential Manager |
| "Run on schedule" | `launchd`; not offered yet | a `systemd --user` unit the switch writes (`ScheduleUnit`) | not offered |
| The browsers' agent | `launchd`; not registered yet | started by the browser host when a job is asked for (`OnDemandAgent`) | not offered |
| Browser to agent | XPC mach service | Unix socket in `$XDG_RUNTIME_DIR`, peer uid checked | none: Chrome cannot be connected yet |
| Chrome host manifest | as Swift | `~/.config/<browser>/NativeMessagingHosts` | registry; not offered yet |

A feature a system lacks is hidden or says so; it is never a silent no-op.

The two macOS login items need an app bundle with the plists of `macos/Support/LaunchAgents`, which nothing under `app/`
builds, and the `SMAppService` calls of `AppModel.swift`. Until both are there the app says it cannot register them.

## Go and Rust in one process: gusset

On macOS and Linux the app is one program, and Go is its host: `vani app` (`cmd/vani`, build tag `vaniapp`)
links `app/engine`, the umbrella `libgusset.a` holding gusset and this workspace, and runs the window on the
main thread. gusset calls go from Go to Rust only (`nocallback`), so the window's requests are *pulled*: Go
parks a worker in `OP_NEXT` until the window has a request line, runs it on the `jobsServer` that also answers
`vani jobs serve`, and hands each response line back with `OP_ANSWER`. The lines are serve's NDJSON, unchanged.

- `vani_kit::bridge` holds the queues and knows nothing of gusset; `app/engine` registers the opcodes on it.
- `vani_app_init` ignores SIGPIPE for the process, as Rust's own `main` does: writing to a child that is gone is
  an error, not the end of the app.
- `JobsServeClient` starts its serve through a `ServeLauncher`: a child process, or the bridge.
- When the engine can no longer be called (a panic poisons its gusset handle) the window stays open, since it may hold
  edits that are nowhere else: every session ends, and `JobsServeClient` starts its next serve as a child.
- What spends, what must be killable and what needs a key stays a child process with a built environment:
  runs, the daemon, drafts, retriage, résumé work. The binding never carries a key.
- Windows has no gusset (it refuses the target), so there the Rust binary is the host and serve is a child.
  The same binary is the quick way to run the app in development.
- One Rust archive per Go binary: a `-tags tessl` build takes tessl's engine from this umbrella too. Opcodes
  0 to 0x7fff_ffff that tessl uses are never reused; the app's start at 0x5641_0000.

## Decisions

- **Patterns** use `regex` with ASCII classes (`(?-u:\b)`) where JavaScript or Swift means ASCII.
- **Whole numbers**: `2.0` reads as 2 and `1.9` is refused, as Swift's decoder does. Decode through `wire`.
- **Preferences** (`UserDefaults` in Swift) are one 0600 `preferences.json` in the store folder, read and written
  through `preferences`; an unreadable file reads as empty and is not overwritten until a value is set. On a Mac a key
  the file lacks is read from the Swift app's `dev.vbcr.vani.apply` defaults, so what the owner set there, and
  `defaults write`, still count; one removed in the port is `null` in the file. The port never writes those defaults.
- **Site sign-ins on macOS** are internet-password items in the Data Protection Keychain under the access group,
  through Security.framework; elsewhere they are items of the platform store plus one index item.
- **A demo build** is told by its bundle id on macOS and by an executable named `vani-apply-demo` elsewhere.
- **Agent socket framing** off macOS: a little-endian `u32` length and one JSON object, 1 MiB at most, each way.

## The window

`vani-apply/src` mirrors `Sources/VaniApply`: one module per Swift file, same type names. `lib.rs` declares them
all; a view that is not ported yet is a stub that says so on screen.

- **Models are entities.** Each `@Observable` model is a struct held in an `Entity<T>`; a change ends in
  `cx.notify()`, and a view that shows a model observes it. The app-wide ones (`AppModel`, `JobsModel`,
  `PipelineModel`, `AuditModel`, `DoctorModel`, `ExclusionsModel`, `FeedbackCoordinator`) are reached through one
  `AppModels` global (`cx.global::<AppModels>()`), as the Swift views reach them through the environment.
- **Nothing blocks the UI thread.** A kit call that starts `vani`, reads a file or asks the key store runs on
  `cx.background_executor()`; its result is applied only if it is still the one wanted (the Swift models'
  generation checks are kept).
- **Views hold only view state.** Text shown, enabled rules and wording come from the model or the kit, as in
  Swift, so they can be tested without a window.
- **Look**: gpui-component widgets, coloured by `vani_chrome::SemanticTone`; nothing hard-codes a colour. Icons are
  the bundled Lucide set. Layout follows the Swift view: same sections, order, labels and empty states. Both themes,
  and a window from 820x520 up. Long lists are virtual.
- **Accessibility** is part of the port: a role and label on every control, keyboard reach and a visible focus, and
  every id the Swift view gives as `accessibilityIdentifier` or a demo id is the GPUI element id.
- **Untrusted text** (postings, page labels, model output) is shown as plain text: no Markdown, no HTML, no links
  that open by themselves. A link opens through `external::open`, which takes http and https only.
- **Shortcuts** use `secondary-` (Cmd on a Mac, Ctrl elsewhere), and a label shows the system's own form.
- **Tests** are `#[gpui_kit::test]` with `gpui_kit::test`: the Swift model tests against fakes, and each view
  opened, read and clicked. `app/scripts/shot.sh` runs the real app on the demo state and takes pictures.

### Shared pieces

What a pane calls, one line each; the doc comment of each has the rest. A pane is `XView::new(window, cx)`, made anew
each time it is shown, inside `vani_chrome::PaneScroll` (or its own virtual list).

- **A sheet**: `impl responsive_layout::Sheet for MySheet` with an `AdaptiveModalSheet::new(id, title, self, cx)` in
  `render`, then `open_sheet(&entity, window, cx)`; `close_sheet(cx.entity_id(), window, cx)` from its own Save. With
  an `error_slot`, a failed edit shows in the sheet.
- **A question before what cannot be undone**: `feedback.update(cx, |f, cx| f.confirm(title, message, label, action,
  cx))`, with `feedback` from `AppModels` and `action` a `model_work::Action`.
- **An undo**: `f.show_undo(message, undo, cx)` after the change is made.
- **An error**: `app.update(cx, |app, cx| app.set_action_error(message, cx))` for a line, `f.present_error(error, title,
  retry, on_dismiss, cx)` for a `UserFacingError` with Retry, `InlineErrorBanner` for one that belongs in the pane.
  `set_notice` says what is not an error, `f.announce_status` what only a screen reader needs.
- **A kit call in the background**: in a model or a view, `model_work::run(cx, async move |this, cx| ..)` with
  `let work = cx.update(|cx| model_work::blocking(cx, move || ..)); work.await` in it. Dropping the `Completion` does
  not stop the work.
- **Another pane**: `vani_apply_app::show_pane(Pane::Jobs, cx)`; a Resume Studio window: `open_studio(key, cx)`.
- **Out of the app**: `external::{open, open_file, reveal, save_path, open_one_file}`. None opens anything in a demo.
- **Controls** (`accessibility_controls`): `AccessibleIconButton`, `AccessibleCopyButton`, `AccessibleSpinner`,
  `InlineLoadingStatus`, `accessible_busy_button`, `AccessibleLabeledField`, `Disclosure`, `AccessibleSectionCard`,
  `AccessibleSelectionChip`, `AccessibleStatusBadge`, `ReorderControlPair`, `heading`. Text of its own is
  `Label::new(..).id(..)`: without an id it is not in the accessibility tree.
- **Layout and look**: `responsive_layout::{wrap_layout, AdaptiveMetricGrid, ScaledAnalyticsCard}`;
  `vani_chrome::{TextStyles, Chrome, SemanticTone, status, metric_value, one_line, divider}`: `.font_caption()`,
  `.text_secondary(cx)`, `.card_style(cx)`, `.semantic_surface(tone, bordered, cx)`.
- **Keys**: `window_key_monitor::bind_key("secondary-f", Action, Some("KeyContext"), cx)` and `shortcut_text` for its
  label (`KeyBinding::new` refuses `secondary-`); `WindowKeyDownMonitor` for keys that yield to text and sheets.
- **Quitting**: `vani_apply_app::quit(cx)`, never `cx.quit()`. A quit from the system comes in through
  `vani_kit::app_kit` to `should_terminate`, and one from the Go host to `quit_with_host`; both save the note drafts.
- **Resume Studio drafts**: edits that are not fitted yet are kept in `ResumeDraftStore` after every change and come
  back with the job's next Studio window. The Swift app has no such file and asks instead. A demo keeps none.
- **Tests**: `test_app::TestApp::new(cx).await` has the models over a temporary store and opens windows; `act` runs one
  step and draws. An own element is found by its id only with `.test_support()` (`gpui_kit::base::TestSupportExt`).

## Tests

`src/foo.rs` has its tests in `src/foo/tests.rs` (`#[cfg(test)] mod tests;`). Port the assertions of the Swift
test file, the adversarial ones first; `macos/Tests/VaniApplyKitTests/Fixtures` and `extension/test/vectors`
are read in place (`env!("CARGO_MANIFEST_DIR")`), never copied. A Swift test with no meaning here is left out
and named in the module's test file with the reason.
