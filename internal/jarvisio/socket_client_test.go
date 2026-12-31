package jarvisio

import (
	"context"
	"encoding/json"
	"net"
	"os"
	"path/filepath"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

type fakeUnixJarvis struct {
	t        *testing.T
	sockPath string
	ln       net.Listener
	accepts  atomic.Int32
	dropNext atomic.Bool
	mu       sync.Mutex
	values   map[string]string
	inserted []struct {
		key    string
		target InsertTarget
	}
}

func startFakeUnixJarvis(t *testing.T, initial map[string]string) *fakeUnixJarvis {
	t.Helper()
	dir, err := os.MkdirTemp("/tmp", "vanisock-")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(dir) })
	sockPath := filepath.Join(dir, "jarvis.sock")
	ln, err := net.Listen("unix", sockPath)
	if err != nil {
		t.Fatal(err)
	}
	vals := make(map[string]string, len(initial))
	for k, v := range initial {
		vals[k] = v
	}
	s := &fakeUnixJarvis{
		t:        t,
		sockPath: sockPath,
		ln:       ln,
		values:   vals,
	}
	t.Cleanup(func() {
		_ = ln.Close()
		_ = closePooledSocket(sockPath)
	})
	go s.serve()
	return s
}

func (s *fakeUnixJarvis) serve() {
	for {
		conn, err := s.ln.Accept()
		if err != nil {
			return
		}
		s.accepts.Add(1)
		go s.handleConn(conn)
	}
}

func (s *fakeUnixJarvis) handleConn(conn net.Conn) {
	defer conn.Close()
	dec := json.NewDecoder(conn)
	enc := json.NewEncoder(conn)
	for {
		var req request
		if err := dec.Decode(&req); err != nil {
			return
		}
		if s.dropNext.Swap(false) {
			return
		}
		switch req.Op {
		case "hello":
			_ = enc.Encode(response{ID: req.ID, OK: true, Result: json.RawMessage(`{"protocol":1,"ops":["jarvis.inputs.list-keys","jarvis.inputs.get","jarvis.inputs.put","jarvis.inputs.insert-input"]}`)})
		case opList:
			s.mu.Lock()
			keys := make([]string, 0, len(s.values))
			for k := range s.values {
				keys = append(keys, k)
			}
			s.mu.Unlock()
			raw, _ := json.Marshal(map[string]any{"keys": keys})
			_ = enc.Encode(response{ID: req.ID, OK: true, Result: raw})
		case opGet:
			var p struct {
				Key string `json:"key"`
			}
			_ = json.Unmarshal(req.Params, &p)
			s.mu.Lock()
			val, ok := s.values[p.Key]
			s.mu.Unlock()
			if !ok {
				_ = enc.Encode(response{ID: req.ID, OK: false, Error: &struct {
					Code    string `json:"code"`
					Message string `json:"message"`
				}{Code: CodeJarvis, Message: "inputs value is not stored"}})
				continue
			}
			raw, _ := json.Marshal(map[string]any{"key": p.Key, "value": stringValue{Type: "string", Text: val}})
			_ = enc.Encode(response{ID: req.ID, OK: true, Result: raw})
		case opInsertInput:
			var p struct {
				Key    string       `json:"key"`
				Target InsertTarget `json:"target"`
			}
			_ = json.Unmarshal(req.Params, &p)
			s.mu.Lock()
			s.inserted = append(s.inserted, struct {
				key    string
				target InsertTarget
			}{p.Key, p.Target})
			s.mu.Unlock()
			raw, _ := json.Marshal(map[string]any{"injected": true, "key": p.Key, "target": p.Target})
			_ = enc.Encode(response{ID: req.ID, OK: true, Result: raw})
		default:
			_ = enc.Encode(response{ID: req.ID, OK: false, Error: &struct {
				Code    string `json:"code"`
				Message string `json:"message"`
			}{Code: CodeBadRequest, Message: "unknown op"}})
		}
	}
}

func TestPersistentUnixSocketNineFieldsZeroSubprocesses(t *testing.T) {
	contacts := map[string]string{
		"given_name":  "Ada",
		"family_name": "Lovelace",
		"email":       "ada@example.com",
		"phone":       "+1-555-0100",
		"city":        "London",
		"country":     "UK",
		"linkedin":    "https://linkedin.com/in/ada",
		"github":      "https://github.com/ada",
		"website":     "https://ada.example.com",
	}
	srv := startFakeUnixJarvis(t, contacts)

	// No Binary, Root, or Bank configured — guarantees zero subprocess spawns.
	c := Client{Socket: srv.sockPath, Timeout: 3 * time.Second}
	defer c.Close()

	keys, err := c.List(context.Background())
	if err != nil {
		t.Fatalf("List: %v", err)
	}
	if len(keys) != 9 {
		t.Fatalf("List returned %d keys, want 9", len(keys))
	}
	for k, want := range contacts {
		got, err := c.Get(context.Background(), k)
		if err != nil {
			t.Fatalf("Get(%s): %v", k, err)
		}
		if got != want {
			t.Fatalf("Get(%s) = %q, want %q", k, got, want)
		}
	}
	// All 10 RPCs (1 List + 9 Gets) must have reused the single persistent connection.
	if got := srv.accepts.Load(); got != 1 {
		t.Fatalf("socket accepts = %d, want 1 persistent connection", got)
	}

	// Blind insert-input over the same persistent socket.
	target := InsertTarget{Role: "text_field", Name: "Email", Identifier: "email-field"}
	if err := c.InsertInput(context.Background(), "email", target); err != nil {
		t.Fatalf("InsertInput: %v", err)
	}
	if got := srv.accepts.Load(); got != 1 {
		t.Fatalf("socket accepts after InsertInput = %d, want 1", got)
	}
}

func TestPersistentUnixSocketAutoReconnects(t *testing.T) {
	srv := startFakeUnixJarvis(t, map[string]string{"email": "ada@example.com"})
	c := Client{Socket: srv.sockPath, Timeout: 3 * time.Second}
	defer c.Close()

	if val, err := c.Get(context.Background(), "email"); err != nil || val != "ada@example.com" {
		t.Fatalf("initial Get = %q, %v", val, err)
	}
	if got := srv.accepts.Load(); got != 1 {
		t.Fatalf("initial accepts = %d, want 1", got)
	}

	// Force server to drop the existing connection on next request.
	srv.dropNext.Store(true)
	if val, err := c.Get(context.Background(), "email"); err != nil || val != "ada@example.com" {
		t.Fatalf("reconnected Get = %q, %v", val, err)
	}
	if got := srv.accepts.Load(); got != 2 {
		t.Fatalf("accepts after reconnect = %d, want 2", got)
	}
}
