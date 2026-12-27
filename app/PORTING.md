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
| Login items | `launchd` | `systemd --user` | not offered |
| Browser to agent | XPC mach service | Unix socket in `$XDG_RUNTIME_DIR`, peer uid checked | host runs jobs itself |
| Chrome host manifest | as Swift | `~/.config/<browser>/NativeMessagingHosts` | registry; not offered yet |

A feature a system lacks is hidden or says so; it is never a silent no-op.

## Tests

`src/foo.rs` has its tests in `src/foo/tests.rs` (`#[cfg(test)] mod tests;`). Port the assertions of the Swift
test file, the adversarial ones first; `macos/Tests/VaniApplyKitTests/Fixtures` and `extension/test/vectors`
are read in place (`env!("CARGO_MANIFEST_DIR")`), never copied. A Swift test with no meaning here is left out
and named in the module's test file with the reason.
