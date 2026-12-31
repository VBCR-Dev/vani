// Package jarvisio talks to `jarvis serve` over a persistent Unix domain socket
// (the server checks the peer's uid), or over the stdin and stdout of a child it
// starts when Socket is unset or cannot be reached. There is no network listener. Contact values travel only on that local transport and never
// into a log line this package writes.
package jarvisio

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"time"
)

const (
	// Application is Vani's inputs profile.
	Application = "vani"

	opPut         = "jarvis.inputs.put"
	opList        = "jarvis.inputs.list-keys"
	opGet         = "jarvis.inputs.get"
	opInsertInput = "jarvis.inputs.insert-input"

	// CodeJarvis is an input jarvis refused or could not store or read.
	// CodeBadRequest is a request jarvis could not decode. CodeUnavailable means
	// serve was not asked, did not answer, or was busy with another controller.
	CodeJarvis      = "E_JARVIS"
	CodeBadRequest  = "E_BAD_REQUEST"
	CodeUnavailable = "unavailable"

	defaultTimeout = 8 * time.Second
	maxTimeout     = 20 * time.Second
	maxReplyBytes  = 1 << 20
)

// InsertTarget identifies the destination control for blind secret injection.
type InsertTarget struct {
	Role       string `json:"role,omitempty"`
	Name       string `json:"name,omitempty"`
	Identifier string `json:"identifier,omitempty"`
	Window     string `json:"window,omitempty"`
	PID        uint32 `json:"pid,omitempty"`
}

// Error is a failed jarvis call. Message never includes a contact value this
// client sent or received.
type Error struct {
	Code    string
	Message string
}

func (e *Error) Error() string {
	if e == nil {
		return ""
	}
	return e.Code + ": " + e.Message
}

// Unavailable reports that jarvis serve was not asked or did not answer.
func Unavailable(err error) bool {
	var e *Error
	return errors.As(err, &e) && e.Code == CodeUnavailable
}

// Client talks to Jarvis over a persistent Unix domain socket when Socket is
// set. When Socket is unset, or no jarvis answers there, and Binary and Root are
// set, it runs one `jarvis serve` process per call instead.
type Client struct {
	// Socket is the absolute path of a running `jarvis serve --listen` Unix
	// domain socket. Calls close together share one connection per process,
	// which is closed when idle and made again when needed.
	Socket string
	// Binary is the jarvis executable for stdio fallback. Root is the product
	// root that holds profiles/vani.json. Bank is optional: see BankPath.
	Binary  string
	Root    string
	Bank    string
	Timeout time.Duration
}

// BankPath is the bank executable jarvis is pointed at: Bank, else the one an
// older jarvis builds at <Root>/build/jarvis-bank when it is there, else empty (a
// jarvis that keeps its inputs in its own vault needs none).
func (c Client) BankPath() string {
	if c.Bank != "" || c.Root == "" {
		return c.Bank
	}
	built := filepath.Join(c.Root, "build", "jarvis-bank")
	if info, err := os.Stat(built); err != nil || !info.Mode().IsRegular() {
		return ""
	}
	return built
}

func (c Client) timeout() time.Duration {
	if c.Timeout <= 0 {
		return defaultTimeout
	}
	if c.Timeout > maxTimeout {
		return maxTimeout
	}
	return c.Timeout
}

// Close closes any pooled persistent Unix socket connection for c.Socket.
func (c Client) Close() error {
	if c.Socket == "" {
		return nil
	}
	return closePooledSocket(filepath.Clean(c.Socket))
}

// idleClose is how long an unused connection is kept. Jarvis serves one
// controller at a time, so holding it longer would lock other vani processes
// out. It is shorter than the time a busy caller waits (maxBusyTries, busyWait).
const idleClose = 500 * time.Millisecond

// persistentConn is the one connection this process holds to a socket path.
type persistentConn struct {
	// turn holds one token: the holder owns the fields below. A channel, not a
	// mutex, so a caller whose context ends stops waiting for it.
	turn chan struct{}
	conn net.Conn
	enc  *json.Encoder
	dec  *json.Decoder
	// room bounds the bytes one reply may take, as the stdio path does.
	room *io.LimitedReader
	seq  uint64
	idle *time.Timer
}

// release gives the turn back and closes the connection if no call uses it soon.
func (p *persistentConn) release() {
	if p.conn != nil {
		p.idle = time.AfterFunc(idleClose, p.closeIdle)
	}
	<-p.turn
}

// closeIdle drops the connection unless a call holds it: that call's release
// sets the timer again.
func (p *persistentConn) closeIdle() {
	select {
	case p.turn <- struct{}{}:
		_ = p.drop()
		<-p.turn
	default:
	}
}

func (p *persistentConn) drop() error {
	if p.conn == nil {
		return nil
	}
	err := p.conn.Close()
	p.conn, p.enc, p.dec, p.room = nil, nil, nil, nil
	return err
}

var (
	socketPoolMu sync.Mutex
	socketPool   = map[string]*persistentConn{}
)

func pooledSocket(path string) *persistentConn {
	socketPoolMu.Lock()
	defer socketPoolMu.Unlock()
	pc, ok := socketPool[path]
	if !ok {
		pc = &persistentConn{turn: make(chan struct{}, 1)}
		socketPool[path] = pc
	}
	return pc
}

// closePooledSocket drops the connection to path. The entry stays, so a call
// waiting its turn on it and a later one still share one connection.
func closePooledSocket(path string) error {
	pc := pooledSocket(path)
	pc.turn <- struct{}{}
	defer func() { <-pc.turn }()
	return pc.drop()
}

type stringValue struct {
	Type string `json:"type"`
	Text string `json:"text"`
}

// Put stores one sensitive string.
func (c Client) Put(ctx context.Context, key, text string) error {
	var out struct {
		Stored bool `json:"stored"`
	}
	err := c.call(ctx, opPut, map[string]any{
		"application": Application,
		"key":         key,
		"value":       stringValue{Type: "string", Text: text},
	}, &out, text)
	if err != nil {
		return err
	}
	if !out.Stored {
		return &Error{Code: CodeJarvis, Message: "jarvis did not store the input"}
	}
	return nil
}

// List returns the stored keys.
func (c Client) List(ctx context.Context) ([]string, error) {
	var out struct {
		Keys []string `json:"keys"`
	}
	if err := c.call(ctx, opList, map[string]string{"application": Application}, &out, ""); err != nil {
		return nil, err
	}
	if out.Keys == nil {
		out.Keys = []string{}
	}
	return out.Keys, nil
}

// Get returns the stored text for key.
func (c Client) Get(ctx context.Context, key string) (string, error) {
	var out struct {
		Key   string      `json:"key"`
		Value stringValue `json:"value"`
	}
	if err := c.call(ctx, opGet, map[string]string{"application": Application, "key": key}, &out, ""); err != nil {
		return "", err
	}
	if out.Value.Type != "string" || out.Value.Text == "" {
		return "", &Error{Code: CodeJarvis, Message: "jarvis returned no string value"}
	}
	return out.Value.Text, nil
}

// InsertInput requests blind injection of a stored secret into a verified target
// without returning the secret value to the caller.
func (c Client) InsertInput(ctx context.Context, key string, target InsertTarget) error {
	var out struct {
		Injected bool         `json:"injected"`
		Key      string       `json:"key"`
		Target   InsertTarget `json:"target"`
	}
	err := c.call(ctx, opInsertInput, map[string]any{
		"application": Application,
		"key":         key,
		"target":      target,
	}, &out, "")
	if err != nil {
		return err
	}
	if !out.Injected {
		return &Error{Code: CodeJarvis, Message: "jarvis did not inject the input"}
	}
	return nil
}

type request struct {
	ID     string          `json:"id"`
	Op     string          `json:"op"`
	Params json.RawMessage `json:"params,omitempty"`
}

type response struct {
	ID     string          `json:"id"`
	OK     bool            `json:"ok"`
	Result json.RawMessage `json:"result,omitempty"`
	Error  *struct {
		Code    string `json:"code"`
		Message string `json:"message"`
	} `json:"error,omitempty"`
}

func (c Client) call(ctx context.Context, op string, params any, dest any, secret string) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	rawParams, err := json.Marshal(params)
	if err != nil {
		return &Error{Code: CodeBadRequest, Message: "could not encode the request"}
	}
	// One deadline covers both transports: a socket that hangs until it leaves
	// no time for a child.
	ctx, cancel := context.WithTimeout(ctx, c.timeout())
	defer cancel()
	if c.Socket != "" {
		sent, err := c.callSocket(ctx, op, rawParams, dest, secret)
		// A request the server may have run is not run again elsewhere unless
		// running it twice is the same as once.
		if !Unavailable(err) || (sent && !repeatable(op)) || c.Binary == "" || c.Root == "" || ctx.Err() != nil {
			return err
		}
	}
	return c.callSubprocess(ctx, op, rawParams, dest, secret)
}

// repeatable reports whether running op twice leaves what running it once does.
// An insert types into the target each time.
func repeatable(op string) bool { return op == opPut || op == opList || op == opGet }

const (
	// codeBusy is jarvis's answer while another controller holds it.
	codeBusy     = "E_CONTROLLER_BUSY"
	maxBusyTries = 20
	busyWait     = 50 * time.Millisecond
)

// callSocket makes one call over the pooled connection. sent reports whether
// the request may have reached jarvis without an answer coming back.
func (c Client) callSocket(ctx context.Context, op string, rawParams json.RawMessage, dest any, secret string) (sent bool, err error) {
	if !filepath.IsAbs(c.Socket) || strings.ContainsRune(c.Socket, 0) {
		return false, &Error{Code: CodeUnavailable, Message: "jarvis socket path must be absolute"}
	}
	path := filepath.Clean(c.Socket)
	noAnswer := &Error{Code: CodeUnavailable, Message: "jarvis socket did not answer"}
	pc := pooledSocket(path)
	select {
	case pc.turn <- struct{}{}:
		if pc.idle != nil {
			pc.idle.Stop()
		}
		defer pc.release()
	case <-ctx.Done():
		return false, noAnswer
	}

	redialed := false
	for busy := 0; ; {
		if ctx.Err() != nil {
			return sent, noAnswer
		}
		reused := pc.conn != nil
		var reply response
		if !reused {
			hello, err := pc.dial(ctx, path)
			if err != nil {
				return sent, err
			}
			reply = hello
		}
		if reused || reply.OK {
			pc.seq++
			got, err := pc.exchange(ctx, "c-"+strconv.FormatUint(pc.seq, 10), op, rawParams)
			if err != nil {
				_ = pc.drop()
				sent = true
				// The server may have closed an idle connection: try a new one,
				// once.
				if reused && !redialed && repeatable(op) {
					redialed = true
					continue
				}
				return sent, noAnswer
			}
			reply = got
		}
		if !reply.OK {
			if reply.Error != nil && reply.Error.Code == codeBusy && busy < maxBusyTries {
				busy++
				_ = pc.drop()
				select {
				case <-ctx.Done():
				case <-time.After(busyWait):
				}
				continue
			}
			return false, jarvisError(reply, secret)
		}
		if dest == nil {
			return false, nil
		}
		if err := json.Unmarshal(reply.Result, dest); err != nil {
			return false, &Error{Code: CodeBadRequest, Message: "jarvis reply could not be decoded"}
		}
		return false, nil
	}
}

// dial connects and says hello. A refused hello is returned as the reply, with
// the connection dropped.
func (p *persistentConn) dial(ctx context.Context, path string) (response, error) {
	info, err := os.Lstat(path)
	if err != nil || info.Mode()&os.ModeSocket == 0 {
		return response{}, &Error{Code: CodeUnavailable, Message: "jarvis socket is unavailable"}
	}
	conn, err := (&net.Dialer{}).DialContext(ctx, "unix", path)
	if err != nil {
		return response{}, &Error{Code: CodeUnavailable, Message: "jarvis socket is unavailable"}
	}
	p.conn = conn
	p.room = &io.LimitedReader{R: conn}
	p.enc, p.dec, p.seq = json.NewEncoder(conn), json.NewDecoder(p.room), 0
	params, _ := json.Marshal(map[string]any{"protocol": 1, "host": "vani"})
	hello, err := p.exchange(ctx, "h", "hello", params)
	if err != nil {
		_ = p.drop()
		return response{}, &Error{Code: CodeUnavailable, Message: "jarvis socket did not answer hello"}
	}
	if !hello.OK {
		_ = p.drop()
	}
	return hello, nil
}

// exchange writes one request and reads its reply, both ended by ctx. After an
// error the request may still have been run, and the connection is out of step
// and must be dropped.
func (p *persistentConn) exchange(ctx context.Context, id, op string, params json.RawMessage) (reply response, err error) {
	conn := p.conn
	_ = conn.SetDeadline(time.Time{})
	// Fires on cancellation as well as on the deadline.
	stop := context.AfterFunc(ctx, func() { _ = conn.SetDeadline(time.Unix(1, 0)) })
	defer stop()
	p.room.N = maxReplyBytes
	if err := p.enc.Encode(request{ID: id, Op: op, Params: params}); err != nil {
		return response{}, err
	}
	if err := p.dec.Decode(&reply); err != nil {
		return response{}, err
	}
	if reply.ID != id {
		return response{}, errors.New("reply to another request")
	}
	return reply, nil
}

func (c Client) callSubprocess(ctx context.Context, op string, rawParams json.RawMessage, dest any, secret string) error {
	if c.Binary == "" || c.Root == "" {
		return &Error{Code: CodeUnavailable, Message: "jarvis serve is not configured"}
	}
	if !filepath.IsAbs(c.Binary) || !filepath.IsAbs(c.Root) {
		return &Error{Code: CodeUnavailable, Message: "jarvis binary and root must be absolute paths"}
	}
	info, err := os.Lstat(c.Binary)
	if err != nil || !info.Mode().IsRegular() {
		return &Error{Code: CodeUnavailable, Message: "jarvis executable is missing"}
	}
	ctx, cancel := context.WithCancel(ctx) // the caller has set the deadline
	defer cancel()

	args := []string{"serve", "--root", c.Root}
	if bank := c.BankPath(); bank != "" {
		args = append(args, "--bank", bank)
	}
	cmd := exec.CommandContext(ctx, c.Binary, args...)
	// Wait must never depend on a descendant: it closes the pipes once the
	// child has exited, and WaitDelay bounds anything it would still wait on to
	// one second after the call's own deadline. The client starts the child in
	// the caller's process group and does not signal descendants: one that
	// outlives the child is left running, but its writes to the closed stderr
	// pipe fail, so a stderr-only flood ends with the call.
	cmd.WaitDelay = time.Second
	cmd.Env = []string{"PATH=" + os.Getenv("PATH"), "TMPDIR=" + os.TempDir()}
	stdin, err := cmd.StdinPipe()
	if err != nil {
		return &Error{Code: CodeUnavailable, Message: "jarvis serve did not start"}
	}
	stdout, err := cmd.StdoutPipe()
	if err != nil {
		return &Error{Code: CodeUnavailable, Message: "jarvis serve did not start"}
	}
	stderr, err := cmd.StderrPipe()
	if err != nil {
		return &Error{Code: CodeUnavailable, Message: "jarvis serve did not start"}
	}
	if err := cmd.Start(); err != nil {
		return &Error{Code: CodeUnavailable, Message: "jarvis serve did not start"}
	}
	// Drain stderr, keeping none of it: a child that writes more than the pipe
	// holds would otherwise block on it and never reply. This ends when the
	// pipe does, which is when Wait closes it (below), not when every holder of
	// the write end has gone: a descendant that inherited stderr cannot hold the
	// call.
	go func() { _, _ = io.Copy(io.Discard, stderr) }()
	errCh := make(chan error, 1)
	go func() {
		// Wait closes the stdout pipe when the process has exited, and replies
		// the process wrote just before exiting (it exits on stdin EOF) are
		// still in that pipe: closing it under the reader below loses them, and
		// the call reads as "did not answer". So Wait runs only once the
		// replies are read (every path below calls cancel first) or the
		// deadline killed the process, whose pipe then holds nothing to lose.
		<-ctx.Done()
		errCh <- cmd.Wait()
	}()

	enc := json.NewEncoder(stdin)
	helloParams, _ := json.Marshal(map[string]any{"protocol": 1, "host": "vani"})
	callParams := rawParams
	writeErr := enc.Encode(request{ID: "h", Op: "hello", Params: helloParams})
	if writeErr == nil {
		writeErr = enc.Encode(request{ID: "c", Op: op, Params: callParams})
	}
	_ = stdin.Close()
	// A failed write (EPIPE: the child exited without reading stdin) does not
	// discard replies the child already wrote: they are read below, bounded by
	// maxReplyBytes and the call's deadline like any other, and used when both
	// are complete and valid. Only when they are not does the write error name
	// the failure: serve did not start.
	noReply := func() error {
		cancel()
		<-errCh
		if writeErr != nil {
			return &Error{Code: CodeUnavailable, Message: "jarvis serve did not start"}
		}
		return &Error{Code: CodeUnavailable, Message: "jarvis serve did not answer"}
	}

	dec := json.NewDecoder(io.LimitReader(stdout, maxReplyBytes))
	var hello, call response
	if err := dec.Decode(&hello); err != nil || hello.ID != "h" {
		return noReply()
	}
	if !hello.OK {
		cancel()
		<-errCh
		return jarvisError(hello, secret)
	}
	if err := dec.Decode(&call); err != nil || call.ID != "c" {
		return noReply()
	}
	// The reply is in hand. Stop the process rather than waiting out its shutdown.
	cancel()
	<-errCh
	if !call.OK {
		return jarvisError(call, secret)
	}
	if dest == nil {
		return nil
	}
	if err := json.Unmarshal(call.Result, dest); err != nil {
		return &Error{Code: CodeBadRequest, Message: "jarvis reply could not be decoded"}
	}
	return nil
}

func jarvisError(r response, secret string) error {
	code, msg := CodeJarvis, "jarvis refused the input"
	if r.Error != nil {
		if r.Error.Code != "" {
			code = r.Error.Code
		}
		if r.Error.Message != "" {
			msg = r.Error.Message
		}
	}
	if secret != "" {
		msg = strings.ReplaceAll(msg, secret, "[redacted]")
	}
	if code == codeBusy {
		// Jarvis did not look at the request, so this is no refusal.
		return &Error{Code: CodeUnavailable, Message: "jarvis is busy with another controller"}
	}
	if code != CodeJarvis && code != CodeBadRequest {
		code = CodeJarvis
	}
	return &Error{Code: code, Message: msg}
}

// NotStored reports a key with no value, so callers can tell it from a read
// that did not run.
func NotStored(err error) bool {
	var e *Error
	return errors.As(err, &e) && e.Code == CodeJarvis && strings.Contains(e.Message, "not stored")
}
