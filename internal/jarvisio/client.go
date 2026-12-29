// Package jarvisio talks to `jarvis serve` over a persistent peer-UID-authenticated
// Unix domain socket (or stdio subprocess fallback when Socket is unset). There is
// no network listener. Contact values travel only on that local transport and never
// into a log line this package writes.
package jarvisio

import (
	"bufio"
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

	// CodeJarvis is a refused input. CodeBadRequest is a request jarvis could
	// not decode. CodeUnavailable means serve was not asked or did not answer.
	CodeJarvis      = "E_JARVIS"
	CodeBadRequest  = "E_BAD_REQUEST"
	CodeUnavailable = "unavailable"

	bankMissing = "bank executable is missing"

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

// BankMissing reports that a read failed because the configured bank path is
// not a regular file. That is not an empty catalog.
func BankMissing(err error) bool {
	var e *Error
	return errors.As(err, &e) && strings.Contains(e.Message, bankMissing)
}

// Unavailable reports that jarvis serve was not asked or did not answer.
func Unavailable(err error) bool {
	var e *Error
	return errors.As(err, &e) && e.Code == CodeUnavailable
}

// Client talks to Jarvis over a persistent Unix domain socket (when Socket is
// set) or falls back to spawning `jarvis serve` over stdio when only Binary and
// Root are configured.
type Client struct {
	// Socket is the absolute path of a running `jarvis serve --listen` Unix
	// domain socket. When set, calls reuse one persistent connection with
	// automatic reconnect and execute zero subprocess spawns.
	Socket string
	// Binary is the jarvis executable for stdio fallback. Root is the product
	// root that holds profiles/vani.json. Bank is optional and only passed when set.
	Binary  string
	Root    string
	Bank    string
	Timeout time.Duration
}

// BankPath is the configured bank executable, or empty when unset.
func (c Client) BankPath() string {
	return c.Bank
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
	return closePooledSocket(c.Socket)
}

type persistentConn struct {
	mu   sync.Mutex
	conn net.Conn
	enc  *json.Encoder
	dec  *json.Decoder
	seq  uint64
}

func (p *persistentConn) closeLocked() {
	if p.conn != nil {
		_ = p.conn.Close()
		p.conn = nil
		p.enc = nil
		p.dec = nil
	}
}

var (
	socketPoolMu sync.Mutex
	socketPool   = map[string]*persistentConn{}
)

func getPooledSocket(path string) *persistentConn {
	socketPoolMu.Lock()
	defer socketPoolMu.Unlock()
	pc, ok := socketPool[path]
	if !ok {
		pc = &persistentConn{}
		socketPool[path] = pc
	}
	return pc
}

func closePooledSocket(path string) error {
	socketPoolMu.Lock()
	pc, ok := socketPool[path]
	if ok {
		delete(socketPool, path)
	}
	socketPoolMu.Unlock()
	if !ok {
		return nil
	}
	pc.mu.Lock()
	defer pc.mu.Unlock()
	if pc.conn == nil {
		return nil
	}
	err := pc.conn.Close()
	pc.conn = nil
	pc.enc = nil
	pc.dec = nil
	return err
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
	if c.Socket != "" {
		return c.callSocket(ctx, op, rawParams, dest, secret)
	}
	return c.callSubprocess(ctx, op, rawParams, dest, secret)
}

func (c Client) callSocket(ctx context.Context, op string, rawParams json.RawMessage, dest any, secret string) error {
	if !filepath.IsAbs(c.Socket) {
		return &Error{Code: CodeUnavailable, Message: "jarvis socket path must be absolute"}
	}
	ctx, cancel := context.WithTimeout(ctx, c.timeout())
	defer cancel()

	pc := getPooledSocket(c.Socket)
	pc.mu.Lock()
	defer pc.mu.Unlock()

	deadline, _ := ctx.Deadline()
	for attempt := 0; attempt < 2; attempt++ {
		if err := ctx.Err(); err != nil {
			return err
		}
		reused := pc.conn != nil
		if !reused {
			conn, err := (&net.Dialer{}).DialContext(ctx, "unix", c.Socket)
			if err != nil {
				return &Error{Code: CodeUnavailable, Message: "jarvis socket is unavailable"}
			}
			_ = conn.SetDeadline(deadline)
			enc := json.NewEncoder(conn)
			dec := json.NewDecoder(bufio.NewReaderSize(conn, 64<<10))
			helloParams, _ := json.Marshal(map[string]any{"protocol": 1, "host": "vani"})
			if err := enc.Encode(request{ID: "h", Op: "hello", Params: helloParams}); err != nil {
				_ = conn.Close()
				return &Error{Code: CodeUnavailable, Message: "jarvis socket handshake failed"}
			}
			var hello response
			if err := dec.Decode(&hello); err != nil || hello.ID != "h" {
				_ = conn.Close()
				return &Error{Code: CodeUnavailable, Message: "jarvis socket did not answer hello"}
			}
			if !hello.OK {
				_ = conn.Close()
				return jarvisError(hello, secret)
			}
			pc.conn = conn
			pc.enc = enc
			pc.dec = dec
		}
		_ = pc.conn.SetDeadline(deadline)
		pc.seq++
		reqID := "c-" + strconv.FormatUint(pc.seq, 10)
		if err := pc.enc.Encode(request{ID: reqID, Op: op, Params: rawParams}); err != nil {
			pc.closeLocked()
			if reused && attempt == 0 {
				continue
			}
			return &Error{Code: CodeUnavailable, Message: "jarvis socket write failed"}
		}
		var call response
		if err := pc.dec.Decode(&call); err != nil || call.ID != reqID {
			pc.closeLocked()
			if reused && attempt == 0 {
				continue
			}
			return &Error{Code: CodeUnavailable, Message: "jarvis socket did not answer"}
		}
		_ = pc.conn.SetDeadline(time.Time{})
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
	return &Error{Code: CodeUnavailable, Message: "jarvis socket did not answer"}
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
	ctx, cancel := context.WithTimeout(ctx, c.timeout())
	defer cancel()

	args := []string{"serve", "--root", c.Root}
	if c.Bank != "" {
		args = append(args, "--bank", c.Bank)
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
