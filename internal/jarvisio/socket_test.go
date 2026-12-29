package jarvisio

import (
	"bufio"
	"context"
	"encoding/json"
	"net"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func startFakeUnixServer(t *testing.T, handler func(req request) response) string {
	t.Helper()
	dir, err := os.MkdirTemp("/tmp", "vj-")
	if err != nil {
		t.Fatal(err)
	}
	if err := os.Chmod(dir, 0o700); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(dir) })
	sock := filepath.Join(dir, "s.sock")
	ln, err := net.Listen("unix", sock)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = ln.Close() })

	go func() {
		for {
			conn, err := ln.Accept()
			if err != nil {
				return
			}
			go func(c net.Conn) {
				defer func() { _ = c.Close() }()
				r := bufio.NewReader(c)
				enc := json.NewEncoder(c)
				for {
					line, err := r.ReadBytes('\n')
					if err != nil {
						return
					}
					var req request
					if err := json.Unmarshal(line, &req); err != nil {
						return
					}
					if err := enc.Encode(handler(req)); err != nil {
						return
					}
				}
			}(conn)
		}
	}()
	return sock
}

func TestUnixSocketRoundTripAndSecretRedaction(t *testing.T) {
	stored := map[string]string{}
	const secret = "socket-secret-value-42"
	sock := startFakeUnixServer(t, func(req request) response {
		switch req.Op {
		case "hello":
			return response{ID: req.ID, OK: true, Result: json.RawMessage(`{"protocol":1}`)}
		case opPut:
			var p struct {
				Key   string      `json:"key"`
				Value stringValue `json:"value"`
			}
			_ = json.Unmarshal(req.Params, &p)
			if p.Key == "refuse" {
				return response{
					ID: req.ID,
					OK: false,
					Error: &struct {
						Code    string `json:"code"`
						Message string `json:"message"`
					}{Code: CodeJarvis, Message: "bad value " + p.Value.Text},
				}
			}
			stored[p.Key] = p.Value.Text
			return response{ID: req.ID, OK: true, Result: json.RawMessage(`{"stored":true}`)}
		case opList:
			keys := make([]string, 0, len(stored))
			for k := range stored {
				keys = append(keys, k)
			}
			b, _ := json.Marshal(map[string]any{"keys": keys})
			return response{ID: req.ID, OK: true, Result: b}
		case opGet:
			var p struct {
				Key string `json:"key"`
			}
			_ = json.Unmarshal(req.Params, &p)
			v, ok := stored[p.Key]
			if !ok {
				return response{
					ID: req.ID,
					OK: false,
					Error: &struct {
						Code    string `json:"code"`
						Message string `json:"message"`
					}{Code: CodeJarvis, Message: "not stored"},
				}
			}
			b, _ := json.Marshal(map[string]any{"key": p.Key, "value": stringValue{Type: "string", Text: v}})
			return response{ID: req.ID, OK: true, Result: b}
		default:
			return response{ID: req.ID, OK: false}
		}
	})

	// Socket-only client (no Binary/Root) works against the persistent Unix socket.
	c := Client{Socket: sock, Timeout: 3 * time.Second}
	if err := c.Put(context.Background(), "email", secret); err != nil {
		t.Fatalf("Put over socket: %v", err)
	}
	keys, err := c.List(context.Background())
	if err != nil || len(keys) != 1 || keys[0] != "email" {
		t.Fatalf("List over socket = %v, %v", keys, err)
	}
	got, err := c.Get(context.Background(), "email")
	if err != nil || got != secret {
		t.Fatalf("Get over socket = %q, %v", got, err)
	}
	if err := c.Put(context.Background(), "refuse", secret); err == nil || strings.Contains(err.Error(), secret) {
		t.Fatalf("socket refusal must fail and redact secret, got: %v", err)
	}
}

func TestUnixSocketFallsBackToStdioWhenUnavailable(t *testing.T) {
	c := client(t, "ok")
	c.Socket = filepath.Join(t.TempDir(), "missing.sock")
	keys, err := c.List(context.Background())
	if err != nil || len(keys) != 1 || keys[0] != "email" {
		t.Fatalf("expected stdio fallback when socket is missing, got %v, %v", keys, err)
	}
}

func TestUnixSocketOnlyUnavailableWithoutFallback(t *testing.T) {
	c := Client{Socket: filepath.Join(t.TempDir(), "missing.sock"), Timeout: 2 * time.Second}
	keys, err := c.List(context.Background())
	if !Unavailable(err) || keys != nil {
		t.Fatalf("expected CodeUnavailable when socket missing and no fallback, got %v, %v", keys, err)
	}
}
