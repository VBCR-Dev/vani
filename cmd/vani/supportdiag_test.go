package main

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/bharathvbcr/Vani/internal/autofill/eval"
	"github.com/bharathvbcr/Vani/internal/config"
	"github.com/bharathvbcr/Vani/internal/contacts"
	"github.com/bharathvbcr/Vani/internal/track"
)

type fakeDiagJarvisStore struct {
	values map[string]string
	err    error
}

func (f fakeDiagJarvisStore) List(_ context.Context) ([]string, error) {
	if f.err != nil {
		return nil, f.err
	}
	keys := make([]string, 0, len(f.values))
	for k := range f.values {
		keys = append(keys, k)
	}
	return keys, nil
}

func (f fakeDiagJarvisStore) Get(_ context.Context, key string) (string, error) {
	if f.err != nil {
		return "", f.err
	}
	return f.values[key], nil
}

func (f fakeDiagJarvisStore) Put(_ context.Context, _, _ string) error {
	return nil
}

func setupDiagEnv(t *testing.T, identWords string, jarvis contacts.Store, jarvisConfigured bool) (*env, string) {
	t.Helper()
	fakeHome := filepath.Join(t.TempDir(), "diaguser")
	if err := os.MkdirAll(fakeHome, 0o700); err != nil {
		t.Fatal(err)
	}
	t.Setenv("HOME", fakeHome)
	oldHome := autofillHome
	autofillHome = func() (string, error) { return fakeHome, nil }
	t.Cleanup(func() { autofillHome = oldHome })

	oldJarvis := autofillJarvisStore
	autofillJarvisStore = func() (contacts.Store, bool) {
		return jarvis, jarvisConfigured
	}
	t.Cleanup(func() { autofillJarvisStore = oldJarvis })

	stateDir := filepath.Join(t.TempDir(), "state")
	cfgPath := filepath.Join(t.TempDir(), "config.json")
	if err := os.MkdirAll(filepath.Join(stateDir, "tracks"), 0o700); err != nil {
		t.Fatal(err)
	}
	if identWords != "" {
		if err := os.WriteFile(filepath.Join(stateDir, "tracks", track.WordsFile), []byte(identWords), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	cfg := config.Default()
	cfgData, err := json.MarshalIndent(cfg, "", "  ")
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(cfgPath, cfgData, 0o600); err != nil {
		t.Fatal(err)
	}
	return &env{
		configPath: cfgPath,
		stateDir:   stateDir,
	}, stateDir
}

func TestSupportDiagnosticBundleSuccessAndSanitization(t *testing.T) {
	jarvis := fakeDiagJarvisStore{
		values: map[string]string{
			"given_name":  "Zylpha",
			"family_name": "Quornton",
		},
	}
	e, _ := setupDiagEnv(t, "AcmeSecretEmployer\n", jarvis, true)

	// Realistic Workday HTML with active scripts, inline handlers, remote URLs, CSRF token,
	// SPA state attr, prefilled input, prefilled textarea, <option selected>, checked,
	// aria-checked/aria-selected, and Workday dropdown button showing a chosen value.
	rawHTML := `<!doctype html>
<html lang="en">
<head>
  <meta name="csrf-token" content="secret-csrf-12345">
  <link rel="stylesheet" href="https://cdn.myworkdayjobs.com/app.css">
  <script>window.__USER__ = "Zylpha Quornton";</script>
</head>
<body data-initial-state='{"user":"Zylpha"}'>
  <form action="https://wd5.myworkdayjobs.com/submit" method="post" onclick="track()">
    <input type="hidden" name="authenticity_token" value="tok_987654321">
    <label for="wd-first">First Name</label>
    <input id="wd-first" name="firstName" type="text" autocomplete="given-name" value="Zylpha">
    <label id="wd-country-label" for="wd-country">Country</label>
    <button id="wd-country" type="button" data-automation-id="countryDropdown" aria-haspopup="listbox" aria-labelledby="wd-country-label">Yes, I require sponsorship</button>
    <label for="wd-degree">Degree</label>
    <select id="wd-degree" name="degree">
      <option value="">Select...</option>
      <option value="MS" selected>Master's Degree</option>
    </select>
    <input id="wd-agree" type="checkbox" checked aria-checked="true">
    <div role="option" aria-selected="true">Full-time</div>
    <ul data-automation-id="selectedItemList"><li>Zylpha Referral</li></ul>
    <label for="wd-why">Why us?</label>
    <textarea id="wd-why" name="why">I worked at AcmeSecretEmployer</textarea>
  </form>
</body>
</html>`

	payload := diagnosticCaptureInput{
		Version:    1,
		Portal:     "workday",
		Host:       "wd5.myworkdayjobs.com",
		CapturedAt: "2026-12-19T12:00:00Z",
		HTML:       rawHTML,
		Inventory: []diagnosticFieldRow{
			{Kind: "text", Widget: "native", Cls: "standard", Label: "First Name", Name: "firstName", Autocomplete: "given-name", Required: true},
			{Kind: "select", Widget: "combobox", Cls: "standard", Label: "Country", AutomationID: "countryDropdown", Options: 6},
			{Kind: "select", Widget: "native", Cls: "self_id", Label: "", Name: "", AutomationID: "", Autocomplete: "", Options: 3},
		},
		Trace:                json.RawMessage(`{"v":1,"trigger":"fill","exit":"done","portal":"workday","scan":{"fields":3,"capped":false,"nodesCapped":false,"unread":0},"filled":2,"rowsDropped":0,"rows":[]}`),
		BankIdentifyingWords: []string{"BankOwnerAlias"},
	}
	inBytes, err := json.Marshal(payload)
	if err != nil {
		t.Fatal(err)
	}

	outDir := filepath.Join(t.TempDir(), "diag-out")
	var stdout, stderr strings.Builder
	e.stdin = strings.NewReader(string(inBytes))
	e.stdout = &stdout
	e.stderr = &stderr

	if err := e.cmdSupport([]string{"bundle", "--diagnostic-stdin", "--json", "--out-dir", outDir}); err != nil {
		t.Fatalf("cmdSupport diagnostic bundle failed: %v (stderr=%s)", err, stderr.String())
	}

	var reply supportBundleReply
	if err := json.Unmarshal([]byte(stdout.String()), &reply); err != nil {
		t.Fatalf("decode reply: %v\nstdout=%s", err, stdout.String())
	}
	if reply.Dir != outDir {
		t.Fatalf("reply.Dir = %q, want %q", reply.Dir, outDir)
	}
	wantFiles := []string{"attempt-trace.json", "field-inventory.json", "fixture.html", "manifest.json", "support-bundle.json"}
	if strings.Join(reply.Files, ",") != strings.Join(wantFiles, ",") {
		t.Fatalf("reply.Files = %v, want %v", reply.Files, wantFiles)
	}

	fixtureBytes, err := os.ReadFile(filepath.Join(outDir, "fixture.html"))
	if err != nil {
		t.Fatalf("read fixture.html: %v", err)
	}
	fixture := string(fixtureBytes)
	for _, forbidden := range []string{
		"<script", "onclick=", "https://", "csrf-token", "authenticity_token",
		"data-initial-state", "Zylpha", "Quornton", "AcmeSecretEmployer", "BankOwnerAlias",
		"Yes, I require sponsorship", `value="MS" selected`, " checked", "aria-checked", "aria-selected",
		"Zylpha Referral",
	} {
		if strings.Contains(fixture, forbidden) {
			t.Errorf("sanitized fixture.html still contains forbidden token %q:\n%s", forbidden, fixture)
		}
	}
	for _, preserved := range []string{
		"Sanitized workday application form fixture (wd5.myworkdayjobs.com)",
		`id="wd-first"`,
		`data-automation-id="countryDropdown"`,
		`<option value="MS">Master's Degree</option>`,
		`value=""`,
	} {
		if !strings.Contains(fixture, preserved) {
			t.Errorf("sanitized fixture.html missing expected structure %q:\n%s", preserved, fixture)
		}
	}

	// Verify manifest.json is compatible with cmd/autofill-eval.
	manifestBytes, err := os.ReadFile(filepath.Join(outDir, "manifest.json"))
	if err != nil {
		t.Fatalf("read manifest.json: %v", err)
	}
	var manifest diagnosticManifest
	if err := json.Unmarshal(manifestBytes, &manifest); err != nil {
		t.Fatalf("decode manifest.json: %v", err)
	}
	if manifest.Version != 1 || len(manifest.Fixtures) != 1 || manifest.Fixtures[0].Portal != "workday" || manifest.Fixtures[0].DOMFingerprint == "" {
		t.Fatalf("unexpected manifest: %+v", manifest)
	}

	// Verify bank words were never written to any file in the archive.
	for _, name := range wantFiles {
		b, err := os.ReadFile(filepath.Join(outDir, name))
		if err != nil {
			t.Fatal(err)
		}
		if strings.Contains(string(b), "BankOwnerAlias") || strings.Contains(string(b), "Zylpha") || strings.Contains(string(b), "AcmeSecretEmployer") {
			t.Errorf("archive file %s leaked identifying word", name)
		}
	}
}

func TestSupportDiagnosticBundleFailsClosed(t *testing.T) {
	basePayload := func(htmlBody string) diagnosticCaptureInput {
		return diagnosticCaptureInput{
			Version: 1,
			Portal:  "greenhouse",
			Host:    "job-boards.greenhouse.io",
			HTML:    htmlBody,
			Inventory: []diagnosticFieldRow{
				{Kind: "text", Widget: "native", Cls: "standard", Label: "First Name", Name: "first_name"},
			},
			BankIdentifyingWords: []string{"BankUniqueToken"},
		}
	}

	t.Run("missing identifying-words.txt fails closed and writes no files", func(t *testing.T) {
		e, _ := setupDiagEnv(t, "", nil, false)
		outDir := filepath.Join(t.TempDir(), "should-not-exist")
		inBytes, _ := json.Marshal(basePayload(`<form><label>First Name</label><input name="first_name"></form>`))
		var stdout, stderr strings.Builder
		e.stdin = strings.NewReader(string(inBytes))
		e.stdout = &stdout
		e.stderr = &stderr

		err := e.cmdSupport([]string{"bundle", "--diagnostic-stdin", "--json", "--out-dir", outDir})
		if err == nil {
			t.Fatalf("expected fail-closed error when identifying-words.txt is missing")
		}
		if _, statErr := os.Stat(outDir); !errors.Is(statErr, os.ErrNotExist) {
			t.Fatalf("output dir should not exist on failure, stat err=%v", statErr)
		}
	})

	t.Run("configured Jarvis error fails closed and writes no files", func(t *testing.T) {
		e, _ := setupDiagEnv(t, "OwnerIdentTerm\n", fakeDiagJarvisStore{err: errors.New("jarvis offline")}, true)
		outDir := filepath.Join(t.TempDir(), "should-not-exist")
		inBytes, _ := json.Marshal(basePayload(`<form><label>First Name</label><input name="first_name"></form>`))
		var stdout, stderr strings.Builder
		e.stdin = strings.NewReader(string(inBytes))
		e.stdout = &stdout
		e.stderr = &stderr

		err := e.cmdSupport([]string{"bundle", "--diagnostic-stdin", "--json", "--out-dir", outDir})
		if err == nil || !strings.Contains(stdout.String(), "jarvis") {
			t.Fatalf("expected jarvis fail-closed error, got err=%v stdout=%s", err, stdout.String())
		}
		if _, statErr := os.Stat(outDir); !errors.Is(statErr, os.ErrNotExist) {
			t.Fatalf("output dir should not exist on Jarvis failure")
		}
	})

	t.Run("residual Jarvis contact name in page text fails closed without echoing name", func(t *testing.T) {
		jarvis := fakeDiagJarvisStore{values: map[string]string{"given_name": "XyloPerson"}}
		e, _ := setupDiagEnv(t, "OwnerIdentTerm\n", jarvis, true)
		outDir := filepath.Join(t.TempDir(), "should-not-exist")
		inBytes, _ := json.Marshal(basePayload(`<form><h1>Welcome back, XyloPerson</h1><input name="first_name"></form>`))
		var stdout, stderr strings.Builder
		e.stdin = strings.NewReader(string(inBytes))
		e.stdout = &stdout
		e.stderr = &stderr

		err := e.cmdSupport([]string{"bundle", "--diagnostic-stdin", "--json", "--out-dir", outDir})
		if err == nil {
			t.Fatalf("expected fail-closed error when Jarvis name remains in HTML")
		}
		if strings.Contains(err.Error(), "XyloPerson") || strings.Contains(stdout.String(), "XyloPerson") {
			t.Fatalf("error output echoed identifying word: err=%v stdout=%s", err, stdout.String())
		}
		if _, statErr := os.Stat(outDir); !errors.Is(statErr, os.ErrNotExist) {
			t.Fatalf("output dir should not exist when identifying word remains")
		}
	})

	t.Run("residual bank identifying word in inventory fails closed", func(t *testing.T) {
		e, _ := setupDiagEnv(t, "OwnerIdentTerm\n", nil, false)
		outDir := filepath.Join(t.TempDir(), "should-not-exist")
		p := basePayload(`<form><label>First Name</label><input name="first_name"></form>`)
		p.Inventory[0].Label = "Question for BankUniqueToken"
		inBytes, _ := json.Marshal(p)
		var stdout, stderr strings.Builder
		e.stdin = strings.NewReader(string(inBytes))
		e.stdout = &stdout
		e.stderr = &stderr

		err := e.cmdSupport([]string{"bundle", "--diagnostic-stdin", "--json", "--out-dir", outDir})
		if err == nil {
			t.Fatalf("expected fail-closed error when bank identifying word remains in inventory")
		}
		if strings.Contains(err.Error(), "BankUniqueToken") || strings.Contains(stdout.String(), "BankUniqueToken") {
			t.Fatalf("error output echoed bank word: err=%v stdout=%s", err, stdout.String())
		}
	})

	t.Run("residual secret or PII in HTML fails closed", func(t *testing.T) {
		e, _ := setupDiagEnv(t, "OwnerIdentTerm\n", nil, false)
		outDir := filepath.Join(t.TempDir(), "should-not-exist")
		// Build test secret via concatenation to avoid tripping static secret scanners.
		fakeKey := "sk-" + "abcdefghij1234567890klmn"
		inBytes, _ := json.Marshal(basePayload(`<form><p>Debug ` + fakeKey + `</p><input name="first_name"></form>`))
		var stdout, stderr strings.Builder
		e.stdin = strings.NewReader(string(inBytes))
		e.stdout = &stdout
		e.stderr = &stderr

		err := e.cmdSupport([]string{"bundle", "--diagnostic-stdin", "--json", "--out-dir", outDir})
		if err == nil || !strings.Contains(stdout.String(), "[secret]") {
			t.Fatalf("expected secret violation error, got err=%v stdout=%s", err, stdout.String())
		}
		if strings.Contains(err.Error(), fakeKey) || strings.Contains(stdout.String(), fakeKey) {
			t.Fatalf("error output echoed secret: err=%v stdout=%s", err, stdout.String())
		}
	})

	t.Run("residual email in attempt trace fails closed", func(t *testing.T) {
		e, _ := setupDiagEnv(t, "OwnerIdentTerm\n", nil, false)
		outDir := filepath.Join(t.TempDir(), "should-not-exist")
		p := basePayload(`<form><label>First Name</label><input name="first_name"></form>`)
		p.Trace = json.RawMessage(`{"v":1,"error":{"name":"Error","message":"contact person@realcompany.io"}}`)
		inBytes, _ := json.Marshal(p)
		var stdout, stderr strings.Builder
		e.stdin = strings.NewReader(string(inBytes))
		e.stdout = &stdout
		e.stderr = &stderr

		err := e.cmdSupport([]string{"bundle", "--diagnostic-stdin", "--json", "--out-dir", outDir})
		if err == nil || !strings.Contains(stdout.String(), "[pii]") {
			t.Fatalf("expected PII violation error in trace, got err=%v stdout=%s", err, stdout.String())
		}
	})

	t.Run("inventory exceeding 200 rows fails closed", func(t *testing.T) {
		e, _ := setupDiagEnv(t, "OwnerIdentTerm\n", nil, false)
		outDir := filepath.Join(t.TempDir(), "should-not-exist")
		p := basePayload(`<form><input name="f0"></form>`)
		p.Inventory = make([]diagnosticFieldRow, maxDiagnosticInventoryRows+1)
		for i := range p.Inventory {
			p.Inventory[i] = diagnosticFieldRow{Kind: "text", Widget: "native", Cls: "standard", Name: "f"}
		}
		inBytes, _ := json.Marshal(p)
		var stdout, stderr strings.Builder
		e.stdin = strings.NewReader(string(inBytes))
		e.stdout = &stdout
		e.stderr = &stderr

		err := e.cmdSupport([]string{"bundle", "--diagnostic-stdin", "--json", "--out-dir", outDir})
		if err == nil || !strings.Contains(stdout.String(), "exceeds 200 rows") {
			t.Fatalf("expected >200 rows error, got err=%v stdout=%s", err, stdout.String())
		}
	})

	t.Run("subframe leaking identifying word fails closed and writes no files", func(t *testing.T) {
		jarvis := fakeDiagJarvisStore{values: map[string]string{"given_name": "SubframeLeakName"}}
		e, _ := setupDiagEnv(t, "OwnerIdentTerm\n", jarvis, true)
		outDir := filepath.Join(t.TempDir(), "should-not-exist")
		p := basePayload(`<form><label>Top</label><input name="top"></form>`)
		p.Frames = []diagnosticFrameInput{
			{
				FrameID: 7,
				Portal:  "greenhouse",
				Host:    "job-boards.greenhouse.io",
				HTML:    `<form><h2>Hello SubframeLeakName</h2><input name="email"></form>`,
			},
		}
		inBytes, _ := json.Marshal(p)
		var stdout, stderr strings.Builder
		e.stdin = strings.NewReader(string(inBytes))
		e.stdout = &stdout
		e.stderr = &stderr

		err := e.cmdSupport([]string{"bundle", "--diagnostic-stdin", "--json", "--out-dir", outDir})
		if err == nil {
			t.Fatalf("expected fail-closed error when subframe contains identifying word")
		}
		if strings.Contains(stdout.String(), "SubframeLeakName") {
			t.Fatalf("error echoed identifying word: %s", stdout.String())
		}
		if _, statErr := os.Stat(outDir); !errors.Is(statErr, os.ErrNotExist) {
			t.Fatalf("output dir should not exist on subframe failure")
		}
	})
}

func TestSupportDiagnosticMultiFrameShadowDOMAndLargeInventory(t *testing.T) {
	jarvis := fakeDiagJarvisStore{
		values: map[string]string{
			"given_name":  "Zylpha",
			"family_name": "Quornton",
		},
	}
	e, _ := setupDiagEnv(t, "AcmeSecretEmployer\n", jarvis, true)

	topHTML := `<!doctype html>
<html lang="en">
<body>
  <div id="shadow-host">
    <template shadowrootmode="open" onclick="evil()">
      <script>window.__leak = "Zylpha";</script>
      <form action="https://careers.shadow-ui.example/apply">
        <label for="sh-first">First Name</label>
        <input id="sh-first" name="firstName" type="text" value="Zylpha" aria-valuenow="9">
        <button type="button" data-automation-id="countryDropdown" aria-haspopup="listbox">Chosen Country Text</button>
        <div role="option" aria-selected="true">Chosen Option</div>
      </form>
    </template>
  </div>
  <div id="closed-host">
    <template shadowrootmode="closed"><p>Zylpha Closed Secret</p></template>
  </div>
</body>
</html>`

	subHTML := `<!doctype html>
<html lang="en">
<body>
  <form action="https://job-boards.greenhouse.io/submit">
    <label for="gh-email">Email Address</label>
    <input id="gh-email" name="email" type="email" value="zylpha@realcorp.io">
    <label for="gh-pw">Password</label>
    <input id="gh-pw" name="password" type="password" value="hunter2">
  </form>
</body>
</html>`

	// 120 controls including EEO (self_id) and password (secret) rows with cleared text,
	// plus InventoryTotal > 200 to verify inventory_truncated recording.
	inv := make([]diagnosticFieldRow, 0, 120)
	inv = append(inv,
		diagnosticFieldRow{Kind: "text", Widget: "native", Cls: "standard", Label: "First Name", Name: "firstName", Required: true},
		diagnosticFieldRow{Kind: "select", Widget: "workday-listbox", Cls: "self_id", Required: false, Options: 4},
		diagnosticFieldRow{Kind: "password", Widget: "native", Cls: "secret", Required: true, Options: 0},
	)
	for i := len(inv); i < 120; i++ {
		inv = append(inv, diagnosticFieldRow{
			Kind:   "text",
			Widget: "native",
			Cls:    "standard",
			Label:  "Question",
			Name:   "q",
		})
	}

	payload := diagnosticCaptureInput{
		Version:            1,
		Portal:             "workday",
		Host:               "wd5.myworkdayjobs.com",
		CapturedAt:         "2026-12-20T10:00:00Z",
		HTML:               topHTML,
		Inventory:          inv,
		InventoryTotal:     235,
		InventoryTruncated: true,
		Frames: []diagnosticFrameInput{
			{
				FrameID: 7,
				Portal:  "greenhouse",
				Host:    "job-boards.greenhouse.io",
				HTML:    subHTML,
				Inventory: []diagnosticFieldRow{
					{Kind: "email", Widget: "native", Cls: "standard", Label: "Email Address", Name: "email", Autocomplete: "email", Required: true},
					{Kind: "password", Widget: "native", Cls: "secret", Required: true},
				},
				InventoryTotal: 2,
			},
		},
	}

	inBytes, err := json.Marshal(payload)
	if err != nil {
		t.Fatal(err)
	}
	bundleDir := filepath.Join(t.TempDir(), "vani-diagnostic-20261220T100000Z")
	var stdout, stderr strings.Builder
	e.stdin = strings.NewReader(string(inBytes))
	e.stdout = &stdout
	e.stderr = &stderr

	if err := e.cmdSupport([]string{"bundle", "--diagnostic-stdin", "--json", "--out-dir", bundleDir}); err != nil {
		t.Fatalf("multi-frame diagnostic bundle failed: %v (stdout=%s stderr=%s)", err, stdout.String(), stderr.String())
	}

	// Verify declarative shadow DOM survived sanitization with sensitive data stripped.
	fixtureBytes, err := os.ReadFile(filepath.Join(bundleDir, "fixture.html"))
	if err != nil {
		t.Fatal(err)
	}
	fixture := string(fixtureBytes)
	if !strings.Contains(fixture, `<template shadowrootmode="open">`) {
		t.Fatalf("expected declarative open shadow DOM template in fixture.html:\n%s", fixture)
	}
	for _, forbidden := range []string{"Zylpha", "Chosen Country Text", "aria-selected", "aria-valuenow", "onclick=", "Closed Secret", "<script"} {
		if strings.Contains(fixture, forbidden) {
			t.Errorf("fixture.html still contains %q:\n%s", forbidden, fixture)
		}
	}

	// Verify subframe HTML was written and sanitized.
	frameBytes, err := os.ReadFile(filepath.Join(bundleDir, "frame-7.html"))
	if err != nil {
		t.Fatalf("expected frame-7.html in bundle: %v", err)
	}
	frameHTML := string(frameBytes)
	if strings.Contains(frameHTML, "zylpha@realcorp.io") || strings.Contains(frameHTML, "hunter2") {
		t.Fatalf("frame-7.html leaked values:\n%s", frameHTML)
	}

	// Verify support-bundle.json and manifest.json record truncation and frame metadata.
	var sb supportBundle
	sbBytes, err := os.ReadFile(filepath.Join(bundleDir, "support-bundle.json"))
	if err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(sbBytes, &sb); err != nil {
		t.Fatal(err)
	}
	if sb.DiagnosticCapture == nil || sb.DiagnosticCapture.InventoryCount != 120 || sb.DiagnosticCapture.InventoryTotal != 235 || !sb.DiagnosticCapture.InventoryTruncated {
		t.Fatalf("unexpected diagnostic capture inventory metadata: %+v", sb.DiagnosticCapture)
	}
	if len(sb.DiagnosticCapture.Frames) != 1 || sb.DiagnosticCapture.Frames[0].File != "frame-7.html" {
		t.Fatalf("unexpected diagnostic capture frames: %+v", sb.DiagnosticCapture.Frames)
	}

	// Now test end-to-end `vani support import-fixture <bundle-dir> --slug ...`
	fixturesDir := filepath.Join(t.TempDir(), "fixtures")
	if err := os.MkdirAll(fixturesDir, 0o755); err != nil {
		t.Fatal(err)
	}
	// Seed an existing manifest.json with a fixture and a gate to verify upsert preserves them.
	seedManifest := `{
  "version": 1,
  "fixtures": [
    {
      "portal": "ashby",
      "file": "ashby-acme-2026-12.html",
      "host": "jobs.ashbyhq.com",
      "capturedAt": "2026-12-11",
      "sanitizedBy": "extension/scripts/sanitize-fixture.ts",
      "steps": [{"step": 1, "name": "Application", "file": "ashby-acme-2026-12.html"}]
    }
  ],
  "gates": [
    {"id": "signin", "kind": "signin", "file": "gate-signin.html", "host": "wd5.myworkdayjobs.com", "capturedAt": "2026-12-16", "sanitizedBy": "manual"}
  ]
}
`
	if err := os.WriteFile(filepath.Join(fixturesDir, "manifest.json"), []byte(seedManifest), 0o644); err != nil {
		t.Fatal(err)
	}

	stdout.Reset()
	stderr.Reset()
	if err := e.cmdSupport([]string{"import-fixture", bundleDir, "--slug", "workday-real-2026-12", "--fixtures-dir", fixturesDir}); err != nil {
		t.Fatalf("import-fixture failed: %v (stderr=%s)", err, stderr.String())
	}
	if !strings.Contains(stdout.String(), "REMINDER:") {
		t.Fatalf("expected human review reminder in stdout, got: %s", stdout.String())
	}

	// Verify copied HTML files.
	if _, err := os.Stat(filepath.Join(fixturesDir, "workday-real-2026-12.html")); err != nil {
		t.Fatalf("missing imported top fixture: %v", err)
	}
	if _, err := os.Stat(filepath.Join(fixturesDir, "workday-real-2026-12-frame-7.html")); err != nil {
		t.Fatalf("missing imported subframe fixture: %v", err)
	}

	// Verify manifest.json preserved existing ashby entry + gates and added new entry with frames.
	updatedManifestBytes, err := os.ReadFile(filepath.Join(fixturesDir, "manifest.json"))
	if err != nil {
		t.Fatal(err)
	}
	var updatedManifest struct {
		Version  int                       `json:"version"`
		Fixtures []diagnosticManifestEntry `json:"fixtures"`
		Gates    []json.RawMessage         `json:"gates"`
	}
	if err := json.Unmarshal(updatedManifestBytes, &updatedManifest); err != nil {
		t.Fatal(err)
	}
	if len(updatedManifest.Fixtures) != 2 || len(updatedManifest.Gates) != 1 {
		t.Fatalf("expected 2 fixtures and 1 gate preserved, got fixtures=%d gates=%d", len(updatedManifest.Fixtures), len(updatedManifest.Gates))
	}
	imported := updatedManifest.Fixtures[1]
	if imported.File != "workday-real-2026-12.html" || imported.DOMFingerprint == "" || len(imported.Frames) != 1 || imported.Frames[0].File != "workday-real-2026-12-frame-7.html" {
		t.Fatalf("unexpected imported manifest entry: %+v", imported)
	}

	// One labels file per HTML file. Fields the capture withholds (self-ID, secret) get no row: a label with no matcher
	// matches nothing, and would count as an abstain control that passed.
	readLabels := func(name string) eval.GroundTruthFile {
		t.Helper()
		b, err := os.ReadFile(filepath.Join(fixturesDir, name))
		if err != nil {
			t.Fatal(err)
		}
		var doc eval.GroundTruthFile
		if err := json.Unmarshal(b, &doc); err != nil {
			t.Fatal(err)
		}
		for i, f := range doc.Fields {
			if f.MatchName == "" && f.MatchLabel == "" {
				t.Errorf("%s field %d has no matcher: %+v", name, i, f)
			}
		}
		return doc
	}
	topLabels := readLabels("workday-real-2026-12.labels.json")
	if topLabels.Fixture != "workday-real-2026-12.html" || len(topLabels.Fields) != 118 {
		t.Fatalf("unexpected labels doc: fixture=%q fields=%d", topLabels.Fixture, len(topLabels.Fields))
	}
	if f := topLabels.Fields[0]; f.Abstain || len(f.Expected) != 0 || f.MatchName != "firstName" {
		t.Fatalf("unexpected standard label row[0]: %+v", f)
	}
	frameLabels := readLabels("workday-real-2026-12-frame-7.labels.json")
	if frameLabels.Fixture != "workday-real-2026-12-frame-7.html" || frameLabels.Host != "job-boards.greenhouse.io" || frameLabels.Portal != "greenhouse" ||
		len(frameLabels.Fields) != 1 || frameLabels.Fields[0].MatchName != "email" {
		t.Fatalf("unexpected frame labels doc: %+v", frameLabels)
	}
	if out := stdout.String(); !strings.Contains(out, "3 field(s) have no label row") || !strings.Contains(out, "not scored") {
		t.Errorf("the reminder does not say what is left to do by hand: %s", out)
	}

	// Verify import-fixture refuses a tampered bundle containing an identifying word and writes nothing.
	tamperedFixturesDir := filepath.Join(t.TempDir(), "tampered-fixtures")
	if err := os.WriteFile(filepath.Join(bundleDir, "frame-7.html"), []byte("<html><body><p>AcmeSecretEmployer</p></body></html>"), 0o600); err != nil {
		t.Fatal(err)
	}
	stdout.Reset()
	stderr.Reset()
	if err := e.cmdSupport([]string{"import-fixture", bundleDir, "--slug", "bad-import", "--fixtures-dir", tamperedFixturesDir, "--json"}); err == nil {
		t.Fatalf("expected import-fixture to fail closed on identifying word in subframe")
	}
	if _, statErr := os.Stat(filepath.Join(tamperedFixturesDir, "bad-import.html")); !errors.Is(statErr, os.ErrNotExist) {
		t.Fatalf("import-fixture should write no files on failure")
	}
}

// diagBundleForImport exports a small bundle with a form-bearing subframe.
func diagBundleForImport(t *testing.T, e *env, edit func(*diagnosticCaptureInput)) (string, error) {
	t.Helper()
	payload := diagnosticCaptureInput{
		Version: 1, Portal: "workday", Host: "wd5.myworkdayjobs.com", CapturedAt: "2026-12-20T10:00:00Z",
		HTML:      `<!doctype html><html><body><input name="q1"></body></html>`,
		Inventory: []diagnosticFieldRow{{Kind: "text", Widget: "native", Cls: "standard", Label: "Question", Name: "q1"}},
		Frames: []diagnosticFrameInput{{
			FrameID: 7, Portal: "greenhouse", Host: "job-boards.greenhouse.io",
			HTML:      `<!doctype html><html><body><input name="q2"></body></html>`,
			Inventory: []diagnosticFieldRow{{Kind: "text", Widget: "native", Cls: "standard", Label: "Other", Name: "q2"}},
		}},
	}
	if edit != nil {
		edit(&payload)
	}
	in, err := json.Marshal(payload)
	if err != nil {
		t.Fatal(err)
	}
	dir := filepath.Join(t.TempDir(), "bundle")
	e.stdin, e.stdout, e.stderr = strings.NewReader(string(in)), &strings.Builder{}, &strings.Builder{}
	return dir, e.cmdSupport([]string{"bundle", "--diagnostic-stdin", "--json", "--out-dir", dir})
}

func TestSupportDiagnosticBundleRecordsWhatWasLeftOut(t *testing.T) {
	e, _ := setupDiagEnv(t, "AcmeSecretEmployer\n", nil, false)
	section := func(edit func(*diagnosticCaptureInput)) *supportDiagnosticSection {
		t.Helper()
		dir, err := diagBundleForImport(t, e, edit)
		if err != nil {
			t.Fatal(err)
		}
		b, err := os.ReadFile(filepath.Join(dir, "support-bundle.json"))
		if err != nil {
			t.Fatal(err)
		}
		var sb supportBundle
		if err := json.Unmarshal(b, &sb); err != nil {
			t.Fatal(err)
		}
		return sb.DiagnosticCapture
	}

	d := section(func(p *diagnosticCaptureInput) {
		p.HTMLTruncated = true
		p.Frames[0].HTMLTruncated = true
		p.FramesOmitted = &diagnosticFramesOmitted{Failed: 1, NoHost: 2, TooLarge: 3, Limit: 4}
	})
	if !d.HTMLTruncated || !d.Frames[0].HTMLTruncated || d.FramesTotal != 11 || d.FramesOmitted == nil || *d.FramesOmitted != (diagnosticFramesOmitted{Failed: 1, NoHost: 2, TooLarge: 3, Limit: 4}) {
		t.Fatalf("the bundle does not record what was left out: %+v", d)
	}
	if d := section(nil); d.HTMLTruncated || d.FramesTotal != 1 || d.FramesOmitted != nil {
		t.Fatalf("a complete capture is marked incomplete: %+v", d)
	}
	for _, bad := range []diagnosticFramesOmitted{{Failed: -1}, {Limit: maxDiagnosticOmittedFrames + 1}} {
		if _, err := diagBundleForImport(t, e, func(p *diagnosticCaptureInput) { p.FramesOmitted = &bad }); err == nil {
			t.Errorf("frames_omitted %+v was accepted", bad)
		}
	}
}

func TestSupportImportFixtureKeepsHandWork(t *testing.T) {
	e, _ := setupDiagEnv(t, "AcmeSecretEmployer\n", nil, false)
	bundle, err := diagBundleForImport(t, e, nil)
	if err != nil {
		t.Fatal(err)
	}
	const slug = "workday-real-2026-12"
	dir := t.TempDir()
	path := func(name string) string { return filepath.Join(dir, name) }
	run := func(args ...string) error {
		e.stdout, e.stderr = &strings.Builder{}, &strings.Builder{}
		return e.cmdSupport(append([]string{"import-fixture", bundle, "--slug", slug, "--fixtures-dir", dir}, args...))
	}
	read := func(name string) string {
		t.Helper()
		b, err := os.ReadFile(path(name))
		if err != nil {
			t.Fatal(err)
		}
		return string(b)
	}
	write := func(name, s string) {
		t.Helper()
		if err := os.WriteFile(path(name), []byte(s), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	if err := run(); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(path("manifest.json.lock")); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("the manifest lock was left behind: %v", err)
	}

	// The owner completes the labels and adds a second step.
	const labels, frameLabels = `{"by":"hand"}`, `{"by":"hand too"}`
	write(slug+".labels.json", labels)
	write(slug+"-frame-7.labels.json", frameLabels)
	write(slug+".html", "old page")
	manifest := `{"version":1,"fixtures":[{"portal":"workday","file":"` + slug + `.html","host":"old.example","capturedAt":"2026-01-01","sanitizedBy":"x","domFingerprint":"old","sourceUrl":"https://wd5.example/a","steps":[{"step":2,"name":"Questions & Legal","file":"` + slug + `-step2.html"}]}]}`
	write("manifest.json", manifest)

	if err := run(); err == nil || !strings.Contains(err.Error(), "--force") {
		t.Fatalf("a second import of the slug was not refused: %v", err)
	}
	if read(slug+".html") != "old page" || read("manifest.json") != manifest || read(slug+".labels.json") != labels {
		t.Fatal("a refused import changed a file")
	}

	if err := run("--force"); err != nil {
		t.Fatal(err)
	}
	if read(slug+".labels.json") != labels || read(slug+"-frame-7.labels.json") != frameLabels {
		t.Error("--force replaced labels written by hand")
	}
	if !strings.Contains(read(slug+".html"), `name="q1"`) {
		t.Error("--force did not replace the HTML")
	}
	var doc struct {
		Fixtures []struct {
			diagnosticManifestEntry
			SourceURL string            `json:"sourceUrl"`
			Steps     []json.RawMessage `json:"steps"`
		} `json:"fixtures"`
	}
	got := read("manifest.json")
	if err := json.Unmarshal([]byte(got), &doc); err != nil {
		t.Fatal(err)
	}
	if len(doc.Fixtures) != 1 || len(doc.Fixtures[0].Steps) != 1 || doc.Fixtures[0].SourceURL == "" || !strings.Contains(got, "Questions & Legal") {
		t.Errorf("--force lost hand-written manifest keys: %s", got)
	}
	if f := doc.Fixtures[0]; f.Host != "wd5.myworkdayjobs.com" || f.DOMFingerprint == "old" || len(f.Frames) != 1 {
		t.Errorf("--force did not update the manifest entry: %+v", f)
	}

	// Any one of the slug's files is enough to refuse, the manifest entry included.
	for _, only := range []string{slug + ".html", slug + ".labels.json", slug + "-frame-7.html", slug + "-frame-7.labels.json", "manifest.json"} {
		dir = t.TempDir()
		content := "hand"
		if only == "manifest.json" {
			content = manifest
		}
		write(only, content)
		if err := run(); err == nil {
			t.Errorf("import over an existing %s was not refused", only)
		}
		if read(only) != content {
			t.Errorf("a refused import changed %s", only)
		}
	}
}

func TestSupportImportFixtureWaitsForTheManifestLock(t *testing.T) {
	old := fixturesLockWait
	fixturesLockWait = 50 * time.Millisecond
	defer func() { fixturesLockWait = old }()
	e, _ := setupDiagEnv(t, "AcmeSecretEmployer\n", nil, false)
	bundle, err := diagBundleForImport(t, e, nil)
	if err != nil {
		t.Fatal(err)
	}
	dir := t.TempDir()
	lock := filepath.Join(dir, "manifest.json.lock")
	if err := os.WriteFile(lock, nil, 0o644); err != nil {
		t.Fatal(err)
	}
	e.stdout, e.stderr = &strings.Builder{}, &strings.Builder{}
	if err := e.cmdSupport([]string{"import-fixture", bundle, "--slug", "a", "--fixtures-dir", dir}); err == nil || !strings.Contains(err.Error(), "manifest.json.lock") {
		t.Fatalf("a held manifest lock was ignored: %v", err)
	}
	entries, err := os.ReadDir(dir)
	if err != nil || len(entries) != 1 {
		t.Fatalf("files were written, or another tool's lock removed: %v %v", entries, err)
	}
}

// sanitize-fixture.ts wrote (or, for the edge cases, computes in sanitize-fixture.test.ts) these values.
func TestDiagnosticDOMFingerprintMatchesTheTypeScriptTool(t *testing.T) {
	dir := filepath.Join("..", "..", "extension", "test", "fixtures")
	doc, err := readFixturesManifest(filepath.Join(dir, "manifest.json"))
	if err != nil {
		t.Fatal(err)
	}
	checked := 0
	for _, raw := range append(doc.Fixtures, doc.Gates...) {
		var entry diagnosticManifestEntry
		if err := json.Unmarshal(raw, &entry); err != nil {
			t.Fatal(err)
		}
		if entry.DOMFingerprint == "" {
			continue
		}
		page, err := os.ReadFile(filepath.Join(dir, entry.File))
		if err != nil {
			t.Fatal(err)
		}
		if got := computeDiagnosticDOMFingerprint(string(page)); got != entry.DOMFingerprint {
			t.Errorf("%s: fingerprint %s, manifest has %s", entry.File, got, entry.DOMFingerprint)
		}
		checked++
	}
	if checked < 10 {
		t.Fatalf("only %d fixtures carry a fingerprint", checked)
	}

	b, err := os.ReadFile(filepath.Join("..", "..", "extension", "test", "vectors", "dom-fingerprint.json"))
	if err != nil {
		t.Fatal(err)
	}
	var vectors []struct{ Name, HTML, Fingerprint string }
	if err := json.Unmarshal(b, &vectors); err != nil || len(vectors) == 0 {
		t.Fatalf("vectors: %d, %v", len(vectors), err)
	}
	for _, v := range vectors {
		if got := computeDiagnosticDOMFingerprint(v.HTML); got != v.Fingerprint {
			t.Errorf("%s: fingerprint %s, want %s", v.Name, got, v.Fingerprint)
		}
	}
}
