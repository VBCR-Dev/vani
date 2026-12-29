//go:build !(vaniapp && cgo && (darwin || linux))

package main

import (
	"strings"
	"testing"
)

func TestAppSaysWhenTheBuildHasNone(t *testing.T) {
	code, stdout, stderr := do(t, "app")
	if code != exitRuntime || stdout != "" || !strings.Contains(stderr, "this build of vani has no app") {
		t.Fatalf("vani app: exit %d, stdout %q, stderr %q", code, stdout, stderr)
	}
}
