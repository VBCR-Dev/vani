//go:build vaniapp && cgo && (darwin || linux)

package main

/*
#cgo noescape vani_app_init
#cgo nocallback vani_app_init
#cgo noescape vani_app_main
#cgo nocallback vani_app_main
#cgo noescape vani_app_host_gone
#cgo nocallback vani_app_host_gone
#cgo noescape vani_app_quit
#cgo nocallback vani_app_quit
int vani_app_init(void);
int vani_app_main(void);
void vani_app_host_gone(void);
void vani_app_quit(int host_gone);
*/
import "C"

import (
	"bytes"
	"context"
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"os/signal"
	"runtime"
	"slices"
	"sync"
	"syscall"
	"time"

	"github.com/bharathvbcr/gusset"

	"github.com/bharathvbcr/Vani/internal/config"
)

// `vani app` is the desktop app in one process: the window (app/, Rust) runs on
// the main thread, and the Jobs requests it makes are answered here by the
// jobsServer that also answers `vani jobs serve`, with the same lines. Calls go
// from Go to Rust only, so Go pulls: a goroutine per session parks a gusset
// worker until the window has a line. app/PORTING.md ("Go and Rust in one
// process: gusset") is the design; app/scripts/build.sh builds it.

// Opcodes of app/engine/src/lib.rs.
const (
	opAppAccept         = 0x5641_0000
	opAppNext           = 0x5641_0001
	opAppAnswer         = 0x5641_0002
	opAppEnd            = 0x5641_0003
	opAppSelfTestPanic  = 0x5641_7001
	opAppSelfTestClient = 0x5641_7002
	opAppSelfTestPipe   = 0x5641_7003
)

const (
	// appMaxSessions is MAX_SESSIONS of vani-kit's bridge. A session holds at
	// most two workers (its next, and one answer: serve writes one at a time);
	// one more waits for the next session and one is spare for an end.
	appMaxSessions = 4
	appPoolSize    = 2*appMaxSessions + 2
	// appInlineInput is the largest input gusset copies; a larger one goes in
	// a gusset Buffer.
	appInlineInput = 4096
)

const (
	// appQuitGrace is how long the window has to close once asked to.
	appQuitGrace = 5 * time.Second
	// appDrainGrace is how long the requests already accepted have once the
	// window is gone: a mark being written finishes. DRAIN_GRACE in app/engine
	// is the same bound where AppKit ends the process.
	appDrainGrace = 10 * time.Second
)

// The window toolkits need the process's main thread, and only an init can
// keep the main goroutine on it.
func init() {
	if slices.Contains(os.Args[1:], "app") {
		runtime.LockOSThread()
	}
}

// appWindow is the window as the host sees it; a test replaces it.
type appWindow struct {
	main func() int          // runs it until it quits, on this goroutine
	gone func()              // tells it that no session gets another answer; it stays open and starts a child vani
	quit func(hostGone bool) // asks it to quit; with hostGone, gone too
	exit func(code int)      // ends the process when it will not quit
}

func realAppWindow() appWindow {
	return appWindow{main: func() int { return int(C.vani_app_main()) }, gone: func() { C.vani_app_host_gone() }, quit: quitAppWindow, exit: os.Exit}
}

func quitAppWindow(hostGone bool) {
	var gone C.int
	if hostGone {
		gone = 1
	}
	C.vani_app_quit(gone)
}

func (e *env) cmdApp(args []string) error {
	fs := e.newFlags("app")
	if err := parse(fs, args); err != nil {
		return err
	}
	if fs.NArg() > 0 {
		return usagef("app: takes no arguments")
	}
	ctx, stop := signalContext()
	defer stop()
	return e.hostApp(ctx, realAppWindow())
}

// hostApp serves w until it quits.
func (e *env) hostApp(ctx context.Context, w appWindow) error {
	h, err := openAppEngine()
	if err != nil {
		return err
	}
	return newAppHost(e, h).run(ctx, w)
}

func openAppEngine() (*gusset.Handle, error) {
	if C.vani_app_init() != 0 {
		return nil, errors.New("app: the engine's opcodes did not register; rebuild with app/scripts/build.sh")
	}
	// vani_app_init ignores SIGPIPE, which Go does not see: it would still end
	// the process, and the edits in the window, at a write to a stderr nobody
	// reads any more. Notify and not Ignore, which children would inherit.
	signal.Notify(make(chan os.Signal, 1), syscall.SIGPIPE)
	h, err := gusset.Open(gusset.WithPoolSize(appPoolSize))
	if err != nil {
		return nil, fmt.Errorf("app: %w", err)
	}
	return h, nil
}

// run serves w until it quits. ctx ending (SIGTERM) asks it to quit. An engine
// that can no longer be called does not: the window may hold resume edits that
// are nowhere else, and it goes on with a child vani. It is still the error
// returned once the window is closed.
func (a *appHost) run(ctx context.Context, w appWindow) error {
	defer a.cancel()
	served := make(chan struct{})
	go func() {
		defer close(served)
		a.serve()
	}()

	closed := make(chan struct{})
	go func() {
		select {
		case <-closed:
			return
		case <-ctx.Done():
		case <-a.ctx.Done():
			// Also when run is over and cancels it.
			select {
			case <-closed:
				return
			default:
			}
			w.gone()
			// Said now: on macOS the process ends with the window, and
			// hostApp's error is never printed.
			fmt.Fprintf(a.stderr, "vani: app: the engine stopped; the app goes on with a child vani: %v\n", context.Cause(a.ctx))
			select {
			case <-closed:
				return
			case <-ctx.Done():
			}
		}
		w.quit(false)
		select {
		case <-closed:
		case <-time.After(a.quitGrace):
			fmt.Fprintf(a.stderr, "vani: app: the window did not close within %s; ending the process\n", a.quitGrace)
			w.quit(true)
			w.exit(exitCrash)
		}
	}()
	code := w.main()
	close(closed)

	select {
	case <-served:
	case <-a.ctx.Done():
	case <-time.After(appDrainGrace):
		return fmt.Errorf("app: quit with a request still running after %s", appDrainGrace)
	}
	if a.ctx.Err() != nil {
		// Not closed: a poisoned pool may hold Close for its whole budget.
		return panicError{"the app's engine stopped"}
	}
	switch code {
	case 0:
	case exitCrash:
		return panicError{"the app's window panicked"}
	default:
		return fmt.Errorf("app: the window ended with code %d", code)
	}
	if err := a.h.Close(); err != nil {
		return fmt.Errorf("app: close the engine: %w", err)
	}
	return nil
}

// appHost answers the window's sessions over one gusset handle.
type appHost struct {
	e      *env
	h      *gusset.Handle
	stderr io.Writer
	// ctx ends, with its cause, when a call into the engine fails: a caught
	// panic poisons the handle, and no later call can work.
	ctx    context.Context
	cancel func()
	fail   context.CancelCauseFunc
	// quitGrace is appQuitGrace; a test shortens it.
	quitGrace time.Duration
}

func newAppHost(e *env, h *gusset.Handle) *appHost {
	ctx, fail := context.WithCancelCause(context.Background())
	return &appHost{e: e, h: h, stderr: &lockedWriter{w: e.stderr}, ctx: ctx, fail: fail, cancel: func() { fail(nil) },
		quitGrace: appQuitGrace}
}

type appSession struct {
	ID       uint64  `json:"session"`
	Config   *string `json:"config"`
	StateDir *string `json:"state_dir"`
}

// serve answers every session the window opens and returns once it is gone
// and each has finished, or once the engine failed.
func (a *appHost) serve() {
	var sessions sync.WaitGroup
	defer sessions.Wait()
	for {
		b, ok := a.call(opAppAccept, nil, nil)
		if !ok {
			return
		}
		var s appSession
		if err := json.Unmarshal(b, &s); err != nil {
			a.fail(fmt.Errorf("read a session: %w", err))
			return
		}
		sessions.Go(func() { a.session(s) })
	}
}

// session is one `vani jobs serve` over the bridge.
func (a *appHost) session(s appSession) {
	id := binary.LittleEndian.AppendUint64(nil, s.ID)
	defer a.call(opAppEnd, id, nil)
	defer func() {
		if p := recover(); p != nil {
			writePanic(a.stderr, "vani: app: panic: ", p)
			a.fail(errors.New("a session crashed"))
		}
	}()
	// The window sees the session end and runs the command, which reports the
	// same error where the app shows it.
	e, err := a.sessionEnv(s)
	if err != nil {
		fmt.Fprintf(a.stderr, "vani: app: %v\n", err)
		return
	}
	res, err := e.openJobsResident()
	if err != nil {
		fmt.Fprintf(a.stderr, "vani: app: %v\n", err)
		return
	}
	defer res.Close()

	r, w := io.Pipe()
	defer r.Close()
	go func() {
		defer w.Close()
		for {
			line, ok := a.call(opAppNext, id, nil)
			if !ok {
				return
			}
			if _, err := w.Write(append(line, '\n')); err != nil {
				return
			}
		}
	}()
	srv := newJobsServer(e, res, &appAnswers{send: func(line []byte) { a.call(opAppAnswer, id, line) }})
	srv.limit = serveLimitFunc(os.Getenv)
	if err := srv.serve(r); err != nil {
		fmt.Fprintf(a.stderr, "vani: app: %v\n", err)
	}
}

// sessionEnv resolves a session's paths as a `vani jobs serve` started with
// its two variables would.
func (a *appHost) sessionEnv(s appSession) (*env, error) {
	home, err := os.UserHomeDir()
	if err != nil {
		return nil, fmt.Errorf("home directory: %w", err)
	}
	given := map[string]*string{"VANI_CONFIG": s.Config, "VANI_STATE_DIR": s.StateDir}
	paths, err := config.Resolve(func(name string) string {
		if v, ok := given[name]; ok {
			if v == nil {
				return ""
			}
			return *v
		}
		return os.Getenv(name)
	}, home, runtime.GOOS)
	if err != nil {
		return nil, err
	}
	if paths.Warning != "" {
		fmt.Fprintf(a.stderr, "vani: app: warning: %s\n", paths.Warning)
	}
	return &env{configPath: paths.ConfigPath, stateDir: paths.StateDir, paths: paths, stdout: io.Discard, stderr: a.stderr}, nil
}

// call runs one opcode on input head followed by body and returns its value.
// False is the engine's end (no more sessions, no more input, nobody reading)
// or a failure, which has ended a.ctx.
func (a *appHost) call(op uint32, head, body []byte) ([]byte, bool) {
	out, err := appCall(gusset.ContextWithOpcode(a.ctx, op), a.h, head, body)
	if err == nil && len(out) == 0 {
		err = fmt.Errorf("opcode %#x: empty reply", op)
	}
	if err != nil {
		a.fail(err) // the first cause stays
		return nil, false
	}
	return out[1:], out[0] == 1
}

func appCall(ctx context.Context, h *gusset.Handle, head, body []byte) ([]byte, error) {
	n := len(head) + len(body)
	if n <= appInlineInput {
		return h.Call(ctx, append(append(make([]byte, 0, n), head...), body...))
	}
	in, err := h.NewBuffer(n)
	if err != nil {
		return nil, err
	}
	defer in.Free()
	b := in.Bytes()
	copy(b[copy(b, head):], body)
	out, err := h.CallBuffer(ctx, in)
	if err != nil {
		return nil, err
	}
	defer out.Free()
	return bytes.Clone(out.Bytes()), nil
}

// appAnswers is jobsServer's output: it sends each whole line, however the
// writes are cut. A line nobody reads any more is dropped, as an app that has
// closed its session wants none.
type appAnswers struct {
	send func(line []byte)
	part []byte
}

func (w *appAnswers) Write(p []byte) (int, error) {
	n := len(p)
	for {
		i := bytes.IndexByte(p, '\n')
		if i < 0 {
			w.part = append(w.part, p...)
			return n, nil
		}
		line := p[:i]
		if len(w.part) > 0 {
			line, w.part = append(w.part, line...), nil
		}
		w.send(line)
		p = p[i+1:]
	}
}
