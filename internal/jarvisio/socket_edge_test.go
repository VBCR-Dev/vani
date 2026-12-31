package jarvisio

import (
	"context"
	"encoding/json"
	"errors"
	"net"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

// scripted serves a socket whose every request goes to answer, which returns
// the bytes to send and whether to close the connection afterwards. A client that
// hangs up closes ended, once.
func scripted(t *testing.T, answer func(conn int32, req request) (reply string, hangup bool), ended ...chan struct{}) string {
	t.Helper()
	dir, err := os.MkdirTemp("", "vj-")
	if err != nil {
		t.Fatal(err)
	}
	sock := filepath.Join(dir, "s.sock")
	ln, err := net.Listen("unix", sock)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		_ = ln.Close()
		_ = closePooledSocket(sock)
		_ = os.RemoveAll(dir)
	})
	var conns atomic.Int32
	var once sync.Once
	go func() {
		for {
			c, err := ln.Accept()
			if err != nil {
				return
			}
			n := conns.Add(1)
			go func() {
				defer c.Close()
				dec := json.NewDecoder(c)
				for {
					var req request
					if dec.Decode(&req) != nil {
						once.Do(func() {
							for _, ch := range ended {
								close(ch)
							}
						})
						return
					}
					reply, hangup := answer(n, req)
					if _, err := c.Write([]byte(reply)); err != nil || hangup {
						return
					}
				}
			}()
		}
	}()
	return sock
}

func okReply(req request, result string) string {
	return `{"id":"` + req.ID + `","ok":true,"result":` + result + "}\n"
}

func errReply(req request, code string) string {
	return `{"id":"` + req.ID + `","ok":false,"error":{"code":"` + code + `","message":"busy"}}` + "\n"
}

func TestAnInsertThatMayHaveRunIsNeverRunAgain(t *testing.T) {
	var inserts atomic.Int32
	sock := scripted(t, func(_ int32, req request) (string, bool) {
		switch req.Op {
		case opInsertInput:
			inserts.Add(1)
			return "", true // it ran, and the answer was lost
		case opList:
			return okReply(req, `{"keys":[]}`), false
		}
		return okReply(req, `{}`), false
	})
	c := client(t, "ok") // a child is configured too, and must not be asked
	c.Socket = sock
	if _, err := c.List(context.Background()); err != nil { // so that the insert finds a reused connection
		t.Fatal(err)
	}
	if err := c.InsertInput(context.Background(), "email", InsertTarget{Name: "Email"}); !Unavailable(err) {
		t.Fatalf("err = %v, want unavailable", err)
	}
	if n := inserts.Load(); n != 1 {
		t.Fatalf("the insert reached jarvis %d times, want 1", n)
	}
}

func TestBusySocketIsAskedAgain(t *testing.T) {
	sock := scripted(t, func(conn int32, req request) (string, bool) {
		switch {
		case conn == 1:
			return errReply(req, codeBusy), true // at hello
		case conn == 2 && req.Op == opList:
			return errReply(req, codeBusy), false // at the call
		case req.Op == opList:
			return okReply(req, `{"keys":["email"]}`), false
		}
		return okReply(req, `{}`), false
	})
	c := Client{Socket: sock, Timeout: 5 * time.Second}
	keys, err := c.List(context.Background())
	if err != nil || len(keys) != 1 {
		t.Fatalf("List = %v, %v", keys, err)
	}
}

// Another controller holding jarvis is no refusal: the child is asked, and
// without one the call did not run.
func TestASocketThatStaysBusyIsUnavailable(t *testing.T) {
	sock := scripted(t, func(_ int32, req request) (string, bool) { return errReply(req, codeBusy), true })
	c := client(t, "ok")
	c.Socket = sock
	if _, err := c.List(context.Background()); err != nil {
		t.Fatalf("the child was not asked: %v", err)
	}
	_, err := Client{Socket: sock, Timeout: 5 * time.Second}.List(context.Background())
	if !Unavailable(err) {
		t.Fatalf("err = %v, want unavailable", err)
	}
}

// An idle process must not keep jarvis from the next one.
func TestAnIdleConnectionIsClosed(t *testing.T) {
	ended := make(chan struct{})
	sock := scripted(t, func(_ int32, req request) (string, bool) {
		if req.Op == opGet { // slower than the idle time: a call in progress is not idle
			time.Sleep(idleClose + 200*time.Millisecond)
			return okReply(req, `{"value":{"type":"string","text":"x"}}`), false
		}
		return okReply(req, `{"keys":[]}`), false
	}, ended)
	c := Client{Socket: sock, Timeout: 5 * time.Second}
	if _, err := c.List(context.Background()); err != nil {
		t.Fatal(err)
	}
	if _, err := c.Get(context.Background(), "email"); err != nil {
		t.Fatalf("a call longer than the idle time: %v", err)
	}
	select {
	case <-ended:
	case <-time.After(3 * time.Second):
		t.Fatal("the idle connection stayed open")
	}
	if _, err := c.List(context.Background()); err != nil {
		t.Fatalf("a call after the idle close: %v", err)
	}
}

func TestSocketBadRepliesAreUnavailable(t *testing.T) {
	for name, reply := range map[string]string{
		"malformed":      "not json\n",
		"another id":     `{"id":"zz","ok":true,"result":{"keys":[]}}` + "\n",
		"oversized":      `{"id":"c-1","ok":true,"result":"` + strings.Repeat("a", 2*maxReplyBytes) + `"}` + "\n",
		"closed":         "",
		"half an answer": `{"id":"c-1","ok":tr`,
	} {
		t.Run(name, func(t *testing.T) {
			sock := scripted(t, func(_ int32, req request) (string, bool) {
				if req.Op == "hello" {
					return okReply(req, `{}`), false
				}
				return reply, true
			})
			keys, err := Client{Socket: sock, Timeout: 5 * time.Second}.List(context.Background())
			if !Unavailable(err) || keys != nil {
				t.Fatalf("List = %v, %v; want unavailable", keys, err)
			}
		})
	}
}

func TestManyRepliesTogetherMayPassTheOneReplyBound(t *testing.T) {
	big := strings.Repeat("a", maxReplyBytes/3)
	sock := scripted(t, func(_ int32, req request) (string, bool) {
		if req.Op == opGet {
			return okReply(req, `{"value":{"type":"string","text":"`+big+`"}}`), false
		}
		return okReply(req, `{}`), false
	})
	c := Client{Socket: sock, Timeout: 5 * time.Second}
	for i := range 6 {
		if got, err := c.Get(context.Background(), "email"); err != nil || got != big {
			t.Fatalf("get %d: %d bytes, %v", i, len(got), err)
		}
	}
}

func TestAHungSocketEndsWithTheCallAndWithItsContext(t *testing.T) {
	sock := scripted(t, func(_ int32, req request) (string, bool) {
		if req.Op == "hello" {
			return okReply(req, `{}`), false
		}
		return "", false
	})
	c := client(t, "ok")
	c.Socket, c.Timeout = sock, 300*time.Millisecond
	start := time.Now()
	if _, err := c.List(context.Background()); !Unavailable(err) {
		t.Fatalf("err = %v, want unavailable", err)
	}
	if took := time.Since(start); took > 2*time.Second {
		t.Fatalf("a 300 ms call took %v", took)
	}

	// One caller holds the connection; another that gives up must not wait for it.
	c.Timeout = 5 * time.Second
	first, cancelFirst := context.WithCancel(context.Background())
	done := make(chan error, 1)
	go func() { _, err := c.List(first); done <- err }()
	pc := pooledSocket(sock)
	for len(pc.turn) == 0 {
		time.Sleep(time.Millisecond)
	}
	second, cancelSecond := context.WithTimeout(context.Background(), 50*time.Millisecond)
	defer cancelSecond()
	start = time.Now()
	if _, err := c.List(second); err == nil {
		t.Fatal("a hung socket answered")
	}
	cancelFirst()
	if err := <-done; err == nil || errors.Is(err, os.ErrDeadlineExceeded) {
		t.Fatalf("cancelled call = %v", err)
	}
	if took := time.Since(start); took > 2*time.Second {
		t.Fatalf("cancelled calls took %v", took)
	}
}

func TestBankPathIsOnlyOneThatIsThere(t *testing.T) {
	root := t.TempDir()
	if got := (Client{Root: root}).BankPath(); got != "" {
		t.Fatalf("BankPath = %q with no bank built", got)
	}
	built := filepath.Join(root, "build", "jarvis-bank")
	if err := os.MkdirAll(filepath.Dir(built), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(built, nil, 0o700); err != nil {
		t.Fatal(err)
	}
	if got := (Client{Root: root}).BankPath(); got != built {
		t.Fatalf("BankPath = %q, want %q", got, built)
	}
	if got := (Client{Root: root, Bank: "/x"}).BankPath(); got != "/x" {
		t.Fatalf("BankPath = %q, want the configured one", got)
	}
}
