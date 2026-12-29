//go:build vaniapp && cgo && (darwin || linux)

package main

import (
	"context"
	"encoding/json"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/bharathvbcr/gusset"

	"github.com/bharathvbcr/Vani/internal/config"
)

// These run the host against the real engine archive with no window: a client
// in Rust (opAppSelfTestClient) opens sessions on the bridge as the app's does.
// app/scripts/build.sh --test builds the archive and runs them.

// appRig is a host serving a window that stays open until it is asked to quit.
type appRig struct {
	host   *appHost
	client *gusset.Handle // the Rust client's
	stderr *lockedBuffer
	quits  chan bool
	gone   chan struct{}
	stop   context.CancelFunc
	done   chan error
}

func startAppHost(t *testing.T) *appRig {
	t.Helper()
	h, err := openAppEngine()
	if err != nil {
		t.Fatal(err)
	}
	client, err := gusset.Open(gusset.WithPoolSize(appMaxSessions + 1))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { client.Close() })
	ctx, stop := context.WithCancel(t.Context())
	stderr := &lockedBuffer{}
	r := &appRig{host: newAppHost(&env{stdout: io.Discard, stderr: stderr}, h), client: client, stderr: stderr, quits: make(chan bool, 4), gone: make(chan struct{}, 4), stop: stop, done: make(chan error, 1)}
	asked := make(chan struct{})
	var once sync.Once
	w := appWindow{
		main: func() int {
			<-asked
			quitAppWindow(true) // what vani_app_main does as its window goes
			return 0
		},
		gone: func() { realAppWindow().gone(); r.gone <- struct{}{} },
		quit: func(gone bool) { r.quits <- gone; quitAppWindow(gone); once.Do(func() { close(asked) }) },
		exit: func(code int) { t.Errorf("the host ended the process with %d", code) },
	}
	go func() { r.done <- r.host.run(ctx, w) }()
	t.Cleanup(stop)
	return r
}

func (r *appRig) wait(t *testing.T) error {
	t.Helper()
	select {
	case err := <-r.done:
		return err
	case <-time.After(20 * time.Second):
		t.Fatal("the host hung")
		return nil
	}
}

// ask opens a session for e's paths, sends lines and gives their answers.
func (r *appRig) ask(e *env, lines ...string) (string, error) {
	in, err := json.Marshal(map[string]any{"config": e.configPath, "state_dir": e.stateDir, "lines": lines})
	if err != nil {
		return "", err
	}
	ctx, cancel := context.WithTimeout(context.Background(), 60*time.Second)
	defer cancel()
	out, err := appCall(gusset.ContextWithOpcode(ctx, opAppSelfTestClient), r.client, in, nil)
	return string(out), err
}

func TestAppHostAnswersAsTheCommand(t *testing.T) {
	e, seeds := factsFixture(t, config.Exclude{Titles: []string{"intern"}})
	r := startAppHost(t)
	list := []string{"--view", "all", "--sort", "company"}
	want := cliReply(t, e, (*env).jobsList, list...)
	if len(want) <= appInlineInput {
		t.Fatalf("the list is %d bytes: too small to need a gusset buffer", len(want))
	}
	out, err := r.ask(e, req("1", "list", list...), req("2", "show", seeds[0].key), `not json`,
		`{"id":"big","op":"list","params":{"args":["`+strings.Repeat("x", serveMaxLine)+`"]}}`, req("3", "stats"))
	if err != nil {
		t.Fatal(err)
	}
	got, anon := parseResponses(t, out)
	if string(got["1"].Result) != want {
		t.Errorf("list: the app and the command differ: %s", firstDiff(string(got["1"].Result), want))
	}
	if want := cliReply(t, e, (*env).jobsShow, seeds[0].key); string(got["2"].Result) != want {
		t.Errorf("show: the app and the command differ: %s", firstDiff(string(got["2"].Result), want))
	}
	if !got["3"].OK || got["big"].Error == nil || got["big"].Error.Code != serveErrTooLarge {
		t.Errorf("stats %+v, a line too long %+v", got["3"].Error, got["big"].Error)
	}
	if len(anon) != 1 || anon[0].Error.Code != serveErrBadRequest {
		t.Errorf("a malformed line: %+v", anon)
	}
	r.stop()
	if err := r.wait(t); err != nil {
		t.Errorf("quit on a signal: %v", err)
	}
	if gone := <-r.quits; gone {
		t.Error("a signal told the window the host was gone")
	}
}

// The same against a whole state folder (scripts/demo.sh writes one), named by
// VANI_APP_TEST_DIR: its config.json and state are copied, never written.
func TestAppHostAnswersAStateFolderAsTheCommand(t *testing.T) {
	dir := os.Getenv("VANI_APP_TEST_DIR")
	if dir == "" {
		t.Skip("VANI_APP_TEST_DIR names no folder with a config.json and a state")
	}
	copied := t.TempDir()
	if err := os.CopyFS(filepath.Join(copied, "state"), os.DirFS(filepath.Join(dir, "state"))); err != nil {
		t.Fatal(err)
	}
	cfg, err := os.ReadFile(filepath.Join(dir, "config.json"))
	if err != nil {
		t.Fatal(err)
	}
	e := &env{configPath: filepath.Join(copied, "config.json"), stateDir: filepath.Join(copied, "state")}
	if err := os.WriteFile(e.configPath, cfg, 0o600); err != nil {
		t.Fatal(err)
	}
	fixedNow(t)
	r := startAppHost(t)
	want := cliReply(t, e, (*env).jobsList)
	out, err := r.ask(e, req("1", "list"))
	if err != nil {
		t.Fatal(err)
	}
	got, _ := parseResponses(t, out)
	if string(got["1"].Result) != want || !strings.Contains(want, `"key"`) {
		t.Errorf("the app and the command differ (%d bytes): %s", len(want), firstDiff(string(got["1"].Result), want))
	}
	t.Logf("%d bytes equal", len(want))
}

func TestAppHostKeepsSessionsApart(t *testing.T) {
	one, _ := factsFixture(t, config.Exclude{})
	two := &env{configPath: one.configPath, stateDir: t.TempDir()}
	if err := os.CopyFS(two.stateDir, os.DirFS(one.stateDir)); err != nil {
		t.Fatal(err)
	}
	cliReply(t, two, (*env).jobsMark, "gh:co2:02", "hidden")
	list := []string{"--view", "hidden"}
	if cliReply(t, one, (*env).jobsList, list...) == cliReply(t, two, (*env).jobsList, list...) {
		t.Fatal("the two states answer alike: a mix-up would not show")
	}
	r := startAppHost(t)
	var wg sync.WaitGroup
	for range 3 { // sessions come and go: more in all than may be open at once
		for _, e := range []*env{one, two} {
			wg.Go(func() {
				out, err := r.ask(e, req("1", "list", list...))
				if err != nil {
					// The bridge refuses a session past its limit; the app then runs the command.
					if !strings.Contains(err.Error(), "already open") {
						t.Error(err)
					}
					return
				}
				got, _ := parseResponses(t, out)
				if want := cliReply(t, e, (*env).jobsList, list...); string(got["1"].Result) != want {
					t.Errorf("%s: %s", e.stateDir, firstDiff(string(got["1"].Result), want))
				}
			})
		}
	}
	wg.Wait()
	if t.Failed() {
		t.Logf("stderr: %s", r.stderr)
	}
}

// A session whose ledger cannot open ends, so the app runs the command and
// shows its error; the others go on.
func TestAppHostEndsASessionItCannotServe(t *testing.T) {
	good, _ := factsFixture(t, config.Exclude{})
	r := startAppHost(t)
	bad := &env{configPath: good.configPath, stateDir: "relative/state"}
	if out, err := r.ask(bad, req("1", "list")); err == nil {
		t.Errorf("a relative state folder was served: %s", out)
	}
	if !strings.Contains(r.stderr.String(), "relative") {
		t.Errorf("stderr: %q", r.stderr)
	}
	if _, err := r.ask(good, req("1", "stats")); err != nil {
		t.Error(err)
	}
}

// A child of the window that goes away while its stdin is written is an error
// there, not a SIGPIPE that ends the app; and no child inherits that.
func TestAppHostOutlivesAChildThatStopsReading(t *testing.T) {
	h, err := openAppEngine()
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { h.Close() })
	run := func(script string) string {
		ctx, cancel := context.WithTimeout(t.Context(), 60*time.Second)
		defer cancel()
		out, err := appCall(gusset.ContextWithOpcode(ctx, opAppSelfTestPipe), h, []byte(script), nil)
		if err != nil {
			t.Fatal(err)
		}
		return string(out)
	}
	if got := run("exec 0<&-; sleep 1; exit 7"); got != "7" {
		t.Errorf("exit %s, want 7", got)
	}
	const raise = "kill -PIPE $$; exit 7"
	if got := run(raise); got != "13" { // the signal's number
		t.Errorf("a child of the window ignores SIGPIPE: exit %s", got)
	}
	if err := exec.Command("/bin/sh", "-c", raise).Run(); err == nil || err.Error() != "signal: broken pipe" {
		t.Errorf("a child of the host ignores SIGPIPE: %v", err)
	}
}

func TestAppHostKeepsTheWindowWhenTheEnginePanics(t *testing.T) {
	e, _ := factsFixture(t, config.Exclude{})
	r := startAppHost(t)
	// A client parked on an answer that never comes: serve skips a blank line.
	parked := make(chan error, 1)
	go func() {
		_, err := r.ask(e, "")
		parked <- err
	}()
	time.Sleep(200 * time.Millisecond)
	if _, ok := r.host.call(opAppSelfTestPanic, nil, nil); ok {
		t.Fatal("the self-test did not panic")
	}
	select {
	case <-r.gone:
	case <-time.After(20 * time.Second):
		t.Fatal("the window was not told that no answer will come")
	}
	for deadline := time.Now().Add(20 * time.Second); !strings.Contains(r.stderr.String(), "child vani") && time.Now().Before(deadline); {
		time.Sleep(10 * time.Millisecond)
	}
	if s := r.stderr.String(); !strings.Contains(s, "the app goes on with a child vani") || !strings.Contains(s, "self-test panic") {
		t.Errorf("stderr: %q", s)
	}
	select {
	case err := <-parked:
		if err == nil {
			t.Error("the parked client got an answer")
		}
	case <-time.After(20 * time.Second):
		t.Error("the parked client hung")
	}
	select {
	case <-r.quits:
		t.Error("the window was asked to quit: what is typed in it is lost")
	case err := <-r.done:
		t.Errorf("the host ended under an open window: %v", err)
	case <-time.After(300 * time.Millisecond):
	}
	// SIGTERM still closes it, and the failure is what the process reports.
	r.stop()
	if code := exitCode("app", r.wait(t)); code != exitCrash {
		t.Errorf("exit %d, want %d", code, exitCrash)
	}
	if len(r.gone) != 0 || len(r.quits) != 1 {
		t.Errorf("told %d more times, asked to quit %d times", len(r.gone), len(r.quits))
	}
}

// The host says that the engine stopped on a stderr whose reader may be long
// gone. Saying so must not end the process, which holds the window.
func TestAppHostOutlivesTheReaderOfItsStderr(t *testing.T) {
	const child = "VANI_TEST_APP_STDERR"
	if os.Getenv(child) != "" {
		if _, err := openAppEngine(); err != nil {
			t.Fatal(err)
		}
		if _, err := os.Stderr.WriteString("x"); err == nil {
			t.Fatal("the write to a pipe with no reader worked")
		}
		os.Stdout.WriteString("still here\n")
		os.Exit(0)
	}
	r, w, err := os.Pipe()
	if err != nil {
		t.Fatal(err)
	}
	r.Close()
	defer w.Close()
	ctx, cancel := context.WithTimeout(t.Context(), 60*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, os.Args[0], "-test.run=^TestAppHostOutlivesTheReaderOfItsStderr$")
	cmd.Env = append(os.Environ(), child+"=1")
	cmd.Stderr = w
	if out, err := cmd.Output(); err != nil || !strings.Contains(string(out), "still here") {
		t.Errorf("the host ended with its stderr's reader: %v, %q", err, out)
	}
}

func TestAppHostEndsTheProcessWhenTheWindowWillNotClose(t *testing.T) {
	h, err := openAppEngine()
	if err != nil {
		t.Fatal(err)
	}
	ctx, stop := context.WithCancel(t.Context())
	stop()
	var code atomic.Int64
	ended := make(chan struct{})
	w := appWindow{
		main: func() int { <-ended; return 0 },
		quit: quitAppWindow,
		exit: func(c int) { code.Store(int64(c)); close(ended) },
	}
	stderr := &lockedBuffer{}
	a := newAppHost(&env{stdout: io.Discard, stderr: stderr}, h)
	a.quitGrace = 50 * time.Millisecond
	if err := a.run(ctx, w); err != nil {
		t.Error(err)
	}
	if code.Load() != exitCrash || !strings.Contains(stderr.String(), "did not close") {
		t.Errorf("exit %d, stderr %q", code.Load(), stderr)
	}
}

func TestAppHostAnswersWholeLinesHoweverTheyAreWritten(t *testing.T) {
	var got []string
	w := &appAnswers{send: func(l []byte) { got = append(got, string(l)) }}
	for _, p := range []string{"a", "b\nc\n\nd", "", "e", "\n", "tail"} {
		if n, err := w.Write([]byte(p)); n != len(p) || err != nil {
			t.Fatalf("write %q: %d, %v", p, n, err)
		}
	}
	if s := strings.Join(got, "|"); s != "ab|c||de" {
		t.Errorf("lines %q", s)
	}
}
