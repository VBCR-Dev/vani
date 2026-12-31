package main

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"html"
	"io"
	"maps"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"time"
	"unicode"
	"unicode/utf8"

	"github.com/bharathvbcr/Vani/internal/autofill/eval"
	"github.com/bharathvbcr/Vani/internal/config"
	"github.com/bharathvbcr/Vani/internal/cover"
	"github.com/bharathvbcr/Vani/internal/decide/llmbackend"
	"github.com/bharathvbcr/Vani/internal/track"
)

const (
	diagnosticCaptureVersion    = 1
	maxDiagnosticStdinBytes     = 4 * 1024 * 1024
	maxDiagnosticHTMLBytes      = 2 * 1024 * 1024
	maxDiagnosticTotalHTMLBytes = 4 * 1024 * 1024
	maxDiagnosticInventoryRows  = 200
	maxDiagnosticFrames         = 8
	maxDiagnosticTraceBytes     = 64 * 1024
	maxDiagnosticBankWords      = 4000
	maxDiagnosticHostRunes      = 253
	maxDiagnosticPortalRunes    = 32
	maxDiagnosticOmittedFrames  = 1000
)

// diagnosticFramesOmitted counts the subframes a capture left out, by why: no
// usable answer, no host name, over the payload size, or over the frame limit.
type diagnosticFramesOmitted struct {
	Failed   int `json:"failed,omitempty"`
	NoHost   int `json:"no_host,omitempty"`
	TooLarge int `json:"too_large,omitempty"`
	Limit    int `json:"limit,omitempty"`
}

// total is the number of frames left out, or -1 when a count is out of range.
func (o *diagnosticFramesOmitted) total() int {
	if o == nil {
		return 0
	}
	sum := 0
	for _, n := range []int{o.Failed, o.NoHost, o.TooLarge, o.Limit} {
		if n < 0 || n > maxDiagnosticOmittedFrames {
			return -1
		}
		sum += n
	}
	return sum
}

// diagnosticFrameInput is one captured subframe payload attached to diagnosticCaptureInput.
type diagnosticFrameInput struct {
	FrameID            int                  `json:"frame_id"`
	Host               string               `json:"host"`
	Portal             string               `json:"portal"`
	HTML               string               `json:"html"`
	HTMLTruncated      bool                 `json:"html_truncated,omitempty"`
	Inventory          []diagnosticFieldRow `json:"inventory"`
	InventoryTotal     int                  `json:"inventory_total,omitempty"`
	InventoryTruncated bool                 `json:"inventory_truncated,omitempty"`
	Trace              json.RawMessage      `json:"trace,omitempty"`
}

// diagnosticCaptureInput is the bounded JSON payload read from stdin by
// `vani support bundle --diagnostic-stdin`. BankIdentifyingWords are used
// strictly in memory for redaction screening and are never persisted or logged.
type diagnosticCaptureInput struct {
	Version              int                      `json:"version"`
	Portal               string                   `json:"portal"`
	Host                 string                   `json:"host"`
	CapturedAt           string                   `json:"captured_at,omitempty"`
	HTML                 string                   `json:"html"`
	HTMLTruncated        bool                     `json:"html_truncated,omitempty"`
	Inventory            []diagnosticFieldRow     `json:"inventory"`
	InventoryTotal       int                      `json:"inventory_total,omitempty"`
	InventoryTruncated   bool                     `json:"inventory_truncated,omitempty"`
	Trace                json.RawMessage          `json:"trace,omitempty"`
	Frames               []diagnosticFrameInput   `json:"frames,omitempty"`
	FramesOmitted        *diagnosticFramesOmitted `json:"frames_omitted,omitempty"`
	BankIdentifyingWords []string                 `json:"bank_identifying_words,omitempty"`
}

// diagnosticFieldRow is one redacted field entry in field-inventory.json.
type diagnosticFieldRow struct {
	Kind         string `json:"kind"`
	Widget       string `json:"widget"`
	Cls          string `json:"cls"`
	Label        string `json:"label"`
	Name         string `json:"name"`
	AutomationID string `json:"automationId"`
	Autocomplete string `json:"autocomplete"`
	Required     bool   `json:"required"`
	Options      int    `json:"options"`
}

type diagnosticFrameInventory struct {
	FrameID            int                  `json:"frame_id"`
	Portal             string               `json:"portal"`
	Host               string               `json:"host"`
	File               string               `json:"file"`
	Fields             []diagnosticFieldRow `json:"fields"`
	InventoryTotal     int                  `json:"inventory_total,omitempty"`
	InventoryTruncated bool                 `json:"inventory_truncated,omitempty"`
}

type diagnosticInventoryFile struct {
	Version            int                        `json:"version"`
	CapturedAt         string                     `json:"captured_at"`
	Portal             string                     `json:"portal"`
	Host               string                     `json:"host"`
	Fields             []diagnosticFieldRow       `json:"fields"`
	InventoryTotal     int                        `json:"inventory_total,omitempty"`
	InventoryTruncated bool                       `json:"inventory_truncated,omitempty"`
	Frames             []diagnosticFrameInventory `json:"frames,omitempty"`
}

type diagnosticTraceFile struct {
	Version    int                        `json:"version"`
	CapturedAt string                     `json:"captured_at"`
	Portal     string                     `json:"portal"`
	Host       string                     `json:"host"`
	Trace      json.RawMessage            `json:"trace"`
	Frames     map[string]json.RawMessage `json:"frames,omitempty"`
}

type diagnosticManifestFrame struct {
	FrameID        int    `json:"frameId"`
	Portal         string `json:"portal"`
	Host           string `json:"host"`
	File           string `json:"file"`
	DOMFingerprint string `json:"domFingerprint"`
}

type diagnosticManifestEntry struct {
	Portal         string                    `json:"portal"`
	File           string                    `json:"file"`
	Host           string                    `json:"host"`
	CapturedAt     string                    `json:"capturedAt"`
	SanitizedBy    string                    `json:"sanitizedBy"`
	SourceKind     string                    `json:"sourceKind"`
	DOMFingerprint string                    `json:"domFingerprint"`
	Frames         []diagnosticManifestFrame `json:"frames,omitempty"`
}

type diagnosticManifest struct {
	Version  int                       `json:"version"`
	Fixtures []diagnosticManifestEntry `json:"fixtures"`
}

type supportDiagnosticFrame struct {
	FrameID            int    `json:"frame_id"`
	Portal             string `json:"portal"`
	Host               string `json:"host"`
	File               string `json:"file"`
	DOMFingerprint     string `json:"dom_fingerprint"`
	InventoryCount     int    `json:"inventory_count"`
	InventoryTotal     int    `json:"inventory_total,omitempty"`
	InventoryTruncated bool   `json:"inventory_truncated,omitempty"`
	HasTrace           bool   `json:"has_trace"`
	HTMLTruncated      bool   `json:"html_truncated,omitempty"`
}

type supportDiagnosticSection struct {
	Version            int                      `json:"version"`
	Portal             string                   `json:"portal"`
	Host               string                   `json:"host"`
	CapturedAt         string                   `json:"captured_at"`
	DOMFingerprint     string                   `json:"dom_fingerprint"`
	FixtureFile        string                   `json:"fixture_file"`
	InventoryFile      string                   `json:"inventory_file"`
	TraceFile          string                   `json:"trace_file"`
	ManifestFile       string                   `json:"manifest_file"`
	InventoryCount     int                      `json:"inventory_count"`
	InventoryTotal     int                      `json:"inventory_total,omitempty"`
	InventoryTruncated bool                     `json:"inventory_truncated,omitempty"`
	HasTrace           bool                     `json:"has_trace"`
	Frames             []supportDiagnosticFrame `json:"frames,omitempty"`
	JarvisScreened     bool                     `json:"jarvis_screened"`
	BankWordsCount     int                      `json:"bank_words_count"`
	HTMLTruncated      bool                     `json:"html_truncated,omitempty"`
	// FramesTotal counts the subframes the page had for capture, FramesOmitted those of them not in the bundle.
	FramesTotal   int                      `json:"frames_total,omitempty"`
	FramesOmitted *diagnosticFramesOmitted `json:"frames_omitted,omitempty"`
}

type diagViolation struct {
	Kind   string
	Detail string
}

type diagSanitizeStats struct {
	ScriptsRemoved       int
	EventHandlersRemoved int
	RemoteURLsStripped   int
	CSRFTokensRemoved    int
	ValuesCleared        int
	StateBlocksRemoved   int
	ButtonTextCleared    int
}

type htmlAttr struct {
	name     string
	value    string
	hasValue bool
	start    int
	end      int
}

var (
	diagPortalRe = regexp.MustCompile(`^[a-z0-9_-]{1,32}$`)
	diagHostRe   = regexp.MustCompile(`^[a-z0-9.-]{1,253}$`)
	diagSlugRe   = regexp.MustCompile(`^[a-z0-9][a-z0-9-]{0,63}$`)

	diagCSRFNameRe = regexp.MustCompile(`(?i)(?:^|[_.\-\[])(csrf|xsrf|authenticity_token|_token|__requestverificationtoken|__viewstate|__eventvalidation|viewstate|samlrequest|relaystate|g-recaptcha-response|h-captcha-response|cf-turnstile-response|captcha|turnstile|nonce|signature|session_?id|jsessionid|phpsessid|li_at|jwt|bearer|auth_?token|access_?token|id_?token)(?:$|[_.\-\]])`)
	diagPersonalRe = regexp.MustCompile(`(?i)(?:first|last|full|given|family|email|mail|phone|tel|mobile|cell|address|street|city|zip|postal|ssn|social|linkedin|github|portfolio|website|name)`)

	diagStateContainerIDRe   = regexp.MustCompile(`(?i)^(?:__NEXT_DATA__|__NUXT_DATA__|__INITIAL_STATE__|__APOLLO_STATE__|__PRELOADED_STATE__|initial-state|app-state|user-profile-state)$`)
	diagStateContainerAttrRe = regexp.MustCompile(`(?i)^data-(?:initial-state|apollo-state|preloaded-state|hydration|user-profile|session-state)$`)
	diagStateAttrNameRe      = regexp.MustCompile(`(?i)^data-(?:react-props|props|initial-state|state|hydration|apollo-state|page|user|current-user|session|profile|candidate|applicant|auth|config|bootstrap|preloaded-state|nuxt|next)$`)
	diagSensitiveStateAttrRe = regexp.MustCompile(`(?i)^data-(?:user|current-user|session|profile|candidate|applicant|auth|initial-state|apollo-state|preloaded-state|hydration)$`)

	diagMetaNameRe    = regexp.MustCompile(`(?i)csrf|xsrf|token|nonce|session|auth|user|profile|candidate|applicant|cookie|api[-_]?key|sentry|datadog|segment|recaptcha|turnstile|hcaptcha`)
	diagMetaPropRe    = regexp.MustCompile(`(?i)csrf|xsrf|token|session|auth`)
	diagMetaEquivRe   = regexp.MustCompile(`(?i)^(?:refresh|set-cookie)$`)
	diagIframeTrackRe = regexp.MustCompile(`(?i)recaptcha|hcaptcha|turnstile|googletagmanager|doubleclick|analytics`)

	diagInlineHandlerRe   = regexp.MustCompile(`(?i)^on[a-z]+$`)
	diagCSRFAttrRe        = regexp.MustCompile(`(?i)^(?:nonce|data-csrf|data-csrf-token|data-token|integrity)$`)
	diagSelectionAriaRe   = regexp.MustCompile(`(?i)^aria-(?:checked|selected|pressed|activedescendant|valuetext|valuenow)$`)
	diagSessionCookieRe   = regexp.MustCompile(`(?i)\b(?:JSESSIONID|PHPSESSID|ASP\.NET_SessionId|connect\.sid|li_at|_session_id|XSRF-TOKEN)\s*=\s*[A-Za-z0-9._~+/=%-]{8,}`)
	diagCSSImportRemoteRe = regexp.MustCompile(`(?i)@import\s+(?:url\()?\s*['"]?(?:https?:|//)[^'")\s;]+['"]?\s*\)?\s*;?`)
	diagCSSUrlRemoteRe    = regexp.MustCompile(`(?i)url\(\s*['"]?(?:https?:|//)[^'")]+['"]?\s*\)`)
	diagHTMLCommentRe     = regexp.MustCompile(`(?s)<!--.*?-->`)

	diagSecretPatterns = []struct {
		name string
		re   *regexp.Regexp
	}{
		{"JWT", regexp.MustCompile(`\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\b`)},
		{"AWS access key", regexp.MustCompile(`\bAKIA[0-9A-Z]{16}\b`)},
		{"GitHub token", regexp.MustCompile(`\bgh[pousr]_[A-Za-z0-9]{20,}\b`)},
		{"API key", regexp.MustCompile(`\bsk-[A-Za-z0-9_-]{20,}\b`)},
		{"Stripe key", regexp.MustCompile(`\b(?:sk|pk|rk)_(?:live|test)_[A-Za-z0-9]{16,}\b`)},
		{"Slack token", regexp.MustCompile(`\bxox[baprs]-[A-Za-z0-9-]{10,}\b`)},
		{"Google API key", regexp.MustCompile(`\bAIza[0-9A-Za-z_-]{35}\b`)},
		{"Bearer token", regexp.MustCompile(`(?i)\bBearer\s+[A-Za-z0-9._~+/=-]{20,}\b`)},
		{"Session cookie", diagSessionCookieRe},
		{"Set-Cookie header", regexp.MustCompile(`(?i)\bSet-Cookie\s*:\s*[^;\r\n]{8,}`)},
	}

	diagSSNRe        = regexp.MustCompile(`\b\d{3}-\d{2}-\d{4}\b`)
	diagCreditCardRe = regexp.MustCompile(`\b(?:4\d{3}|5[1-5]\d{2}|3[47]\d{2}|6011)[ -]?\d{4}[ -]?\d{4}[ -]?\d{3,4}\b`)
	diagEmailRe      = regexp.MustCompile(`\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b`)
	diagPhoneRe      = regexp.MustCompile(`(?:\+?1[-.\s]?)?(?:\(\d{3}\)|\d{3})[-.\s]\d{3}[-.\s]\d{4}`)
	diagSynthetic555 = regexp.MustCompile(`555[-.\s]?01\d{2}`)
	diagExampleEmail = regexp.MustCompile(`@example\.(?:com|org|net)$`)
)

var diagChoiceInputTypes = map[string]bool{
	"radio":    true,
	"checkbox": true,
	"submit":   true,
	"button":   true,
	"reset":    true,
	"image":    true,
}

func isHTMLSpace(b byte) bool {
	return b == ' ' || b == '\t' || b == '\n' || b == '\r' || b == '\f'
}

// findTagEnd returns the index of the closing '>' of an HTML tag starting at
// start (where s[start] == '<'), ignoring '>' inside single or double quotes.
func findTagEnd(s string, start int) int {
	n := len(s)
	var quote byte
	for i := start + 1; i < n; i++ {
		c := s[i]
		if quote != 0 {
			if c == quote {
				quote = 0
			}
			continue
		}
		if c == '"' || c == '\'' {
			quote = c
			continue
		}
		if c == '>' {
			return i
		}
	}
	return -1
}

// parseTagName returns the lower-cased tag name and whether it is a closing tag.
func parseTagName(tag string) (name string, closing bool) {
	if len(tag) < 2 || tag[0] != '<' {
		return "", false
	}
	i := 1
	if tag[i] == '/' {
		closing = true
		i++
	}
	start := i
	for i < len(tag) && !isHTMLSpace(tag[i]) && tag[i] != '/' && tag[i] != '>' {
		i++
	}
	return strings.ToLower(tag[start:i]), closing
}

// parseHTMLTagAttrs tokenizes a start tag's attributes quote-aware, matching
// extension/scripts/sanitize-fixture.ts parseTagAttrs.
func parseHTMLTagAttrs(tag string) []htmlAttr {
	var attrs []htmlAttr
	n := len(tag)
	i := 0
	if i < n && tag[i] == '<' {
		i++
		for i < n && !isHTMLSpace(tag[i]) && tag[i] != '/' && tag[i] != '>' {
			i++
		}
	}
	for i < n {
		for i < n && (isHTMLSpace(tag[i]) || tag[i] == '/') {
			i++
		}
		if i >= n || tag[i] == '>' {
			break
		}
		start := i
		i++
		for i < n && !isHTMLSpace(tag[i]) && tag[i] != '/' && tag[i] != '>' && tag[i] != '=' {
			i++
		}
		name := strings.ToLower(tag[start:i])
		j := i
		for j < n && isHTMLSpace(tag[j]) {
			j++
		}
		if j >= n || tag[j] != '=' {
			attrs = append(attrs, htmlAttr{name: name, start: start, end: i})
			continue
		}
		j++
		for j < n && isHTMLSpace(tag[j]) {
			j++
		}
		if j >= n {
			attrs = append(attrs, htmlAttr{name: name, hasValue: true, start: start, end: n})
			break
		}
		q := tag[j]
		if q == '"' || q == '\'' {
			closeIdx := strings.IndexByte(tag[j+1:], q)
			if closeIdx < 0 {
				attrs = append(attrs, htmlAttr{name: name, value: tag[j+1:], hasValue: true, start: start, end: n})
				i = n
			} else {
				valEnd := j + 1 + closeIdx
				attrs = append(attrs, htmlAttr{name: name, value: tag[j+1 : valEnd], hasValue: true, start: start, end: valEnd + 1})
				i = valEnd + 1
			}
		} else {
			k := j
			for k < n && !isHTMLSpace(tag[k]) && tag[k] != '>' {
				k++
			}
			attrs = append(attrs, htmlAttr{name: name, value: tag[j:k], hasValue: true, start: start, end: k})
			i = k
		}
	}
	return attrs
}

func findHTMLAttr(attrs []htmlAttr, name string) (htmlAttr, bool) {
	want := strings.ToLower(name)
	for _, a := range attrs {
		if a.name == want {
			return a, true
		}
	}
	return htmlAttr{}, false
}

func normalizeURIForSchemeCheck(rawVal string) string {
	decoded := html.UnescapeString(rawVal)
	var b strings.Builder
	b.Grow(len(decoded))
	for i := 0; i < len(decoded); i++ {
		if decoded[i] <= 0x20 {
			continue
		}
		b.WriteByte(decoded[i])
	}
	return strings.ToLower(b.String())
}

func isDangerousScriptURI(rawVal string) bool {
	norm := normalizeURIForSchemeCheck(rawVal)
	return strings.HasPrefix(norm, "javascript:") ||
		strings.HasPrefix(norm, "vbscript:") ||
		strings.HasPrefix(norm, "data:text/html")
}

func isRemoteAssetURL(rawVal string, allowEmbedded bool) bool {
	decoded := strings.TrimSpace(html.UnescapeString(rawVal))
	norm := normalizeURIForSchemeCheck(rawVal)
	if strings.HasPrefix(norm, "http:") || strings.HasPrefix(norm, "https:") || strings.HasPrefix(norm, "//") {
		return true
	}
	if allowEmbedded {
		lower := strings.ToLower(decoded)
		return strings.Contains(lower, "http://") || strings.Contains(lower, "https://")
	}
	return false
}

// removeElementBlock skips from the end of an opening tag through its matching
// closing tag (handling nested same-name tags), returning the index after the
// closing tag. If no closing tag exists, returns afterOpen.
func findMatchingCloseEnd(s, tagName string, afterOpen int) (closeStart, closeEnd int, found bool) {
	depth := 1
	i := afterOpen
	n := len(s)
	for i < n {
		lt := strings.IndexByte(s[i:], '<')
		if lt < 0 {
			return -1, -1, false
		}
		pos := i + lt
		if strings.HasPrefix(s[pos:], "<!--") {
			end := strings.Index(s[pos+4:], "-->")
			if end < 0 {
				return -1, -1, false
			}
			i = pos + 4 + end + 3
			continue
		}
		gt := findTagEnd(s, pos)
		if gt < 0 {
			return -1, -1, false
		}
		name, closing := parseTagName(s[pos : gt+1])
		if name == tagName {
			if closing {
				depth--
				if depth == 0 {
					return pos, gt + 1, true
				}
			} else if !strings.HasSuffix(strings.TrimSpace(s[pos:gt]), "/") {
				depth++
			}
		}
		i = gt + 1
	}
	return -1, -1, false
}

// rebuildTag rewrites a start tag's attributes according to sanitization rules.
func rewriteStartTag(tag, tagName string, stats *diagSanitizeStats) string {
	attrs := parseHTMLTagAttrs(tag)
	selfClose := strings.HasSuffix(strings.TrimSpace(tag[:len(tag)-1]), "/")
	inputType := "text"
	if tagName == "input" {
		if a, ok := findHTMLAttr(attrs, "type"); ok && strings.TrimSpace(a.value) != "" {
			inputType = strings.ToLower(strings.TrimSpace(a.value))
		}
	}

	var b strings.Builder
	b.Grow(len(tag))
	b.WriteByte('<')
	b.WriteString(tagName)

	for _, a := range attrs {
		// Strip inline event handlers.
		if diagInlineHandlerRe.MatchString(a.name) {
			stats.EventHandlersRemoved++
			continue
		}
		// Strip CSRF / nonce / integrity attributes.
		if diagCSRFAttrRe.MatchString(a.name) {
			stats.CSRFTokensRemoved++
			continue
		}
		// Strip SPA state data-* attributes.
		if diagStateAttrNameRe.MatchString(a.name) {
			stats.StateBlocksRemoved++
			continue
		}
		// Strip selection / choice ARIA states everywhere.
		if diagSelectionAriaRe.MatchString(a.name) {
			stats.ValuesCleared++
			continue
		}
		// Strip <option selected> and <input checked>.
		if tagName == "option" && a.name == "selected" {
			stats.ValuesCleared++
			continue
		}
		if tagName == "input" && a.name == "checked" {
			stats.ValuesCleared++
			continue
		}
		// Clear prefilled value on non-choice inputs.
		if tagName == "input" && a.name == "value" && !diagChoiceInputTypes[inputType] && inputType != "hidden" {
			if len(a.value) > 0 {
				stats.ValuesCleared++
			}
			b.WriteString(` value=""`)
			continue
		}
		// Neutralize href/action/formaction.
		if a.name == "href" || a.name == "action" || a.name == "formaction" {
			val := strings.TrimSpace(a.value)
			norm := normalizeURIForSchemeCheck(val)
			if isDangerousScriptURI(val) || isRemoteAssetURL(val, false) || strings.HasPrefix(norm, "mailto:") || strings.HasPrefix(norm, "tel:") {
				stats.RemoteURLsStripped++
				b.WriteByte(' ')
				b.WriteString(a.name)
				b.WriteString(`="#"`)
				continue
			}
		}
		// Strip remote/dangerous src/srcset/poster/data-src/data-href/data-url/data-endpoint/background.
		if a.name == "src" || a.name == "srcset" || a.name == "poster" || a.name == "data-src" ||
			a.name == "data-href" || a.name == "data-url" || a.name == "data-endpoint" || a.name == "background" {
			val := strings.TrimSpace(a.value)
			if isDangerousScriptURI(val) || isRemoteAssetURL(val, true) {
				stats.RemoteURLsStripped++
				continue
			}
		}
		// Strip remote CSS url(...) inside style attribute.
		if a.name == "style" && a.hasValue {
			cleaned := diagCSSUrlRemoteRe.ReplaceAllStringFunc(a.value, func(string) string {
				stats.RemoteURLsStripped++
				return "none"
			})
			cleaned = diagCSSImportRemoteRe.ReplaceAllStringFunc(cleaned, func(string) string {
				stats.RemoteURLsStripped++
				return ""
			})
			b.WriteString(` style="`)
			b.WriteString(escapeAttrVal(cleaned))
			b.WriteByte('"')
			continue
		}
		b.WriteByte(' ')
		b.WriteString(tag[a.start:a.end])
	}
	if selfClose {
		b.WriteString(" />")
	} else {
		b.WriteByte('>')
	}
	return b.String()
}

func escapeAttrVal(s string) string {
	return strings.ReplaceAll(strings.ReplaceAll(s, "&", "&amp;"), `"`, "&quot;")
}

func isChoiceTextClearingElement(tagName string, attrs []htmlAttr) bool {
	if tagName == "button" {
		return true
	}
	if role, ok := findHTMLAttr(attrs, "role"); ok {
		r := strings.ToLower(strings.TrimSpace(role.value))
		if r == "button" || r == "combobox" {
			return true
		}
	}
	if autoID, ok := findHTMLAttr(attrs, "data-automation-id"); ok {
		if strings.EqualFold(strings.TrimSpace(autoID.value), "selectedItemList") {
			return true
		}
	}
	return false
}

// sanitizeDiagnosticHTML strips active content, remote URLs, CSRF/session tokens,
// SPA state blocks, prefilled values, selection/ARIA states, and interactive button
// or choice text labels from raw or pre-stripped HTML, and prepends a provenance
// header compatible with cmd/autofill-eval.
func sanitizeDiagnosticHTML(rawHTML, portal, host, capturedAt string) (string, diagSanitizeStats) {
	var stats diagSanitizeStats
	// First drop HTML comments so they never hide tags or leak PII/tokens.
	src := diagHTMLCommentRe.ReplaceAllString(rawHTML, "")

	var out strings.Builder
	out.Grow(len(src))
	i := 0
	n := len(src)

	for i < n {
		lt := strings.IndexByte(src[i:], '<')
		if lt < 0 {
			out.WriteString(src[i:])
			break
		}
		if lt > 0 {
			out.WriteString(src[i : i+lt])
		}
		pos := i + lt
		// Preserve <!doctype ...> declarations.
		if strings.HasPrefix(strings.ToLower(src[pos:]), "<!doctype") {
			gt := findTagEnd(src, pos)
			if gt < 0 {
				break
			}
			out.WriteString(src[pos : gt+1])
			i = gt + 1
			continue
		}
		gt := findTagEnd(src, pos)
		if gt < 0 {
			out.WriteString(src[pos:])
			break
		}
		tag := src[pos : gt+1]
		tagName, closing := parseTagName(tag)
		if tagName == "" {
			out.WriteString(tag)
			i = gt + 1
			continue
		}
		if closing {
			// Skip stray closing tags of removed active elements.
			if tagName == "script" || tagName == "noscript" || tagName == "object" || tagName == "embed" || tagName == "applet" {
				i = gt + 1
				continue
			}
			out.WriteString(tag)
			i = gt + 1
			continue
		}

		attrs := parseHTMLTagAttrs(tag)

		// 1. Remove active blocks: script, noscript, object, embed, applet, base.
		if tagName == "script" || tagName == "noscript" || tagName == "object" || tagName == "embed" || tagName == "applet" {
			stats.ScriptsRemoved++
			if _, closeEnd, ok := findMatchingCloseEnd(src, tagName, gt+1); ok {
				i = closeEnd
			} else {
				i = gt + 1
			}
			continue
		}
		if tagName == "base" {
			stats.RemoteURLsStripped++
			i = gt + 1
			continue
		}

		// 2. Preserve declarative open shadow DOM (<template shadowrootmode="open">),
		// drop closed shadow templates, and remove embedded JSON state containers.
		isOpenShadowTemplate := false
		if tagName == "template" {
			if modeAttr, ok := findHTMLAttr(attrs, "shadowrootmode"); ok {
				mode := strings.ToLower(strings.TrimSpace(modeAttr.value))
				if mode == "open" {
					isOpenShadowTemplate = true
				} else if mode == "closed" {
					if _, closeEnd, ok := findMatchingCloseEnd(src, tagName, gt+1); ok {
						stats.StateBlocksRemoved++
						i = closeEnd
						continue
					}
				}
			}
		}
		if !isOpenShadowTemplate && (tagName == "template" || tagName == "pre" || tagName == "code" || tagName == "div" || tagName == "span") {
			isState := false
			if idAttr, ok := findHTMLAttr(attrs, "id"); ok && diagStateContainerIDRe.MatchString(strings.TrimSpace(idAttr.value)) {
				isState = true
			}
			if !isState {
				for _, a := range attrs {
					if diagStateContainerAttrRe.MatchString(a.name) {
						isState = true
						break
					}
				}
			}
			if isState {
				if _, closeEnd, ok := findMatchingCloseEnd(src, tagName, gt+1); ok {
					stats.StateBlocksRemoved++
					i = closeEnd
					continue
				}
			}
		}

		// 3. Remove external <link> tags.
		if tagName == "link" {
			if href, ok := findHTMLAttr(attrs, "href"); ok && isRemoteAssetURL(href.value, false) {
				stats.RemoteURLsStripped++
				i = gt + 1
				continue
			}
		}

		// 4. Remove CSRF/session/tracking/remote-URL <meta> tags.
		if tagName == "meta" {
			nameAttr, _ := findHTMLAttr(attrs, "name")
			propAttr, _ := findHTMLAttr(attrs, "property")
			equivAttr, _ := findHTMLAttr(attrs, "http-equiv")
			contentAttr, _ := findHTMLAttr(attrs, "content")
			if diagMetaNameRe.MatchString(nameAttr.value) ||
				diagMetaPropRe.MatchString(propAttr.value) ||
				diagMetaEquivRe.MatchString(strings.TrimSpace(equivAttr.value)) ||
				isRemoteAssetURL(contentAttr.value, true) {
				stats.CSRFTokensRemoved++
				i = gt + 1
				continue
			}
		}

		// 5. Remove third-party captcha/tracking/remote/srcdoc <iframe> tags.
		if tagName == "iframe" {
			srcAttr, _ := findHTMLAttr(attrs, "src")
			_, hasSrcdoc := findHTMLAttr(attrs, "srcdoc")
			if hasSrcdoc || diagIframeTrackRe.MatchString(srcAttr.value) || isRemoteAssetURL(srcAttr.value, false) || isDangerousScriptURI(srcAttr.value) {
				if hasSrcdoc {
					stats.ScriptsRemoved++
				} else {
					stats.RemoteURLsStripped++
				}
				if _, closeEnd, ok := findMatchingCloseEnd(src, "iframe", gt+1); ok {
					i = closeEnd
				} else {
					i = gt + 1
				}
				continue
			}
		}

		// 6. Remove hidden CSRF/state <input> elements.
		if tagName == "input" {
			typeAttr, _ := findHTMLAttr(attrs, "type")
			inputType := strings.ToLower(strings.TrimSpace(typeAttr.value))
			if inputType == "hidden" {
				nameAttr, _ := findHTMLAttr(attrs, "name")
				idAttr, _ := findHTMLAttr(attrs, "id")
				valAttr, _ := findHTMLAttr(attrs, "value")
				val := strings.TrimSpace(valAttr.value)
				looksLikeState := (strings.HasPrefix(val, "{") && strings.HasSuffix(val, "}")) ||
					(strings.HasPrefix(val, "[") && strings.HasSuffix(val, "]")) ||
					isRemoteAssetURL(val, true)
				if diagCSRFNameRe.MatchString(nameAttr.value) || diagCSRFNameRe.MatchString(idAttr.value) || looksLikeState {
					stats.CSRFTokensRemoved++
					i = gt + 1
					continue
				}
			}
		}

		// 7. Clear <textarea> content (or drop captcha/CSRF textareas).
		if tagName == "textarea" {
			nameAttr, _ := findHTMLAttr(attrs, "name")
			idAttr, _ := findHTMLAttr(attrs, "id")
			closeStart, closeEnd, ok := findMatchingCloseEnd(src, "textarea", gt+1)
			if diagCSRFNameRe.MatchString(nameAttr.value) || diagCSRFNameRe.MatchString(idAttr.value) {
				stats.CSRFTokensRemoved++
				if ok {
					i = closeEnd
				} else {
					i = gt + 1
				}
				continue
			}
			out.WriteString(rewriteStartTag(tag, tagName, &stats))
			if ok {
				if strings.TrimSpace(src[gt+1:closeStart]) != "" {
					stats.ValuesCleared++
				}
				out.WriteString("</textarea>")
				i = closeEnd
			} else {
				i = gt + 1
			}
			continue
		}

		// 8. Clear contenteditable text.
		if ceAttr, ok := findHTMLAttr(attrs, "contenteditable"); ok {
			ceVal := strings.ToLower(strings.TrimSpace(ceAttr.value))
			if !ceAttr.hasValue || ceVal == "" || ceVal == "true" || ceVal == "plaintext-only" {
				out.WriteString(rewriteStartTag(tag, tagName, &stats))
				if closeStart, closeEnd, found := findMatchingCloseEnd(src, tagName, gt+1); found {
					if strings.TrimSpace(src[gt+1:closeStart]) != "" {
						stats.ValuesCleared++
					}
					out.WriteString("</")
					out.WriteString(tagName)
					out.WriteByte('>')
					i = closeEnd
					continue
				}
				i = gt + 1
				continue
			}
		}

		// 9. Strip remote CSS inside <style> blocks.
		if tagName == "style" {
			out.WriteString(rewriteStartTag(tag, tagName, &stats))
			if closeStart, closeEnd, found := findMatchingCloseEnd(src, "style", gt+1); found {
				css := src[gt+1 : closeStart]
				css = diagCSSImportRemoteRe.ReplaceAllStringFunc(css, func(string) string {
					stats.RemoteURLsStripped++
					return ""
				})
				css = diagCSSUrlRemoteRe.ReplaceAllStringFunc(css, func(string) string {
					stats.RemoteURLsStripped++
					return "none"
				})
				out.WriteString(css)
				out.WriteString("</style>")
				i = closeEnd
				continue
			}
			i = gt + 1
			continue
		}

		// 10. Clear interactive button / combobox / selected-item-list text labels
		// (prevents Workday dropdown chosen values and self-ID/sponsorship picks from leaking).
		if isChoiceTextClearingElement(tagName, attrs) {
			out.WriteString(rewriteStartTag(tag, tagName, &stats))
			if closeStart, closeEnd, found := findMatchingCloseEnd(src, tagName, gt+1); found {
				if strings.TrimSpace(src[gt+1:closeStart]) != "" {
					stats.ButtonTextCleared++
				}
				out.WriteString("</")
				out.WriteString(tagName)
				out.WriteByte('>')
				i = closeEnd
				continue
			}
			i = gt + 1
			continue
		}

		out.WriteString(rewriteStartTag(tag, tagName, &stats))
		i = gt + 1
	}

	cleaned := out.String()
	// Strip inline session cookie assignments.
	cleaned = diagSessionCookieRe.ReplaceAllStringFunc(cleaned, func(string) string {
		stats.CSRFTokensRemoved++
		return ""
	})

	// Prepend provenance comment header.
	datePart := capturedAt
	if len(datePart) >= 10 {
		datePart = datePart[:10]
	}
	if datePart == "" {
		datePart = time.Now().UTC().Format("2006-01-02")
	}
	hostPart := ""
	if host != "" {
		hostPart = fmt.Sprintf(" (%s)", host)
	}
	header := fmt.Sprintf("<!-- Sanitized %s application form fixture%s, captured %s via vani support bundle. Scripts, remote URLs, CSRF tokens, and personal data removed. -->\n",
		portal, hostPart, datePart)
	cleaned = header + strings.TrimLeftFunc(cleaned, unicode.IsSpace)
	return cleaned, stats
}

// scanDiagnosticViolations checks sanitized HTML for forbidden scripts, remote URLs,
// CSRF tokens, SPA state attributes, secrets, and PII patterns, matching
// extension/scripts/sanitize-fixture.ts scanFixtureViolations.
func scanDiagnosticViolations(rawHTML string) []diagViolation {
	var violations []diagViolation
	withoutComments := diagHTMLCommentRe.ReplaceAllString(rawHTML, "")

	i := 0
	n := len(withoutComments)
	for i < n {
		lt := strings.IndexByte(withoutComments[i:], '<')
		if lt < 0 {
			break
		}
		pos := i + lt
		gt := findTagEnd(withoutComments, pos)
		if gt < 0 {
			break
		}
		tag := withoutComments[pos : gt+1]
		tagName, closing := parseTagName(tag)
		i = gt + 1
		if closing || tagName == "" {
			continue
		}
		attrs := parseHTMLTagAttrs(tag)

		if tagName == "script" {
			violations = append(violations, diagViolation{Kind: "script", Detail: "contains <script> tag"})
		}
		if tagName == "iframe" {
			if _, ok := findHTMLAttr(attrs, "srcdoc"); ok {
				violations = append(violations, diagViolation{Kind: "script", Detail: "contains iframe srcdoc attribute"})
			}
		}

		for _, a := range attrs {
			if diagInlineHandlerRe.MatchString(a.name) {
				violations = append(violations, diagViolation{Kind: "script", Detail: "contains inline event handler " + a.name})
			}
			if a.name == "href" || a.name == "src" || a.name == "action" || a.name == "formaction" {
				if isDangerousScriptURI(a.value) {
					violations = append(violations, diagViolation{Kind: "script", Detail: "contains dangerous script URI in " + a.name})
				}
			}
			if a.name == "src" || a.name == "srcset" || a.name == "poster" || a.name == "data-src" ||
				a.name == "background" || a.name == "action" || a.name == "formaction" {
				if isRemoteAssetURL(a.value, true) {
					violations = append(violations, diagViolation{Kind: "remote_url", Detail: "remote URL in " + a.name})
				}
			}
			if (tagName == "link" || tagName == "base" || tagName == "a") && a.name == "href" {
				if isRemoteAssetURL(a.value, false) {
					violations = append(violations, diagViolation{Kind: "remote_url", Detail: "remote href in <" + tagName + ">"})
				}
			}
			if diagSensitiveStateAttrRe.MatchString(a.name) {
				violations = append(violations, diagViolation{Kind: "embedded_state", Detail: "contains serialized state attribute " + a.name})
			}
		}

		if tagName == "input" {
			typeAttr, _ := findHTMLAttr(attrs, "type")
			inputType := strings.ToLower(strings.TrimSpace(typeAttr.value))
			if inputType == "" {
				inputType = "text"
			}
			nameAttr, _ := findHTMLAttr(attrs, "name")
			idAttr, _ := findHTMLAttr(attrs, "id")
			if inputType == "hidden" && (diagCSRFNameRe.MatchString(nameAttr.value) || diagCSRFNameRe.MatchString(idAttr.value)) {
				violations = append(violations, diagViolation{Kind: "csrf_token", Detail: "hidden security input"})
			}
			if !diagChoiceInputTypes[inputType] && inputType != "hidden" {
				valAttr, _ := findHTMLAttr(attrs, "value")
				if strings.TrimSpace(valAttr.value) != "" && (diagPersonalRe.MatchString(nameAttr.value) || diagPersonalRe.MatchString(idAttr.value)) {
					violations = append(violations, diagViolation{Kind: "pii", Detail: "prefilled personal input has value"})
				}
			}
		}
		if tagName == "meta" {
			nameAttr, _ := findHTMLAttr(attrs, "name")
			if strings.Contains(strings.ToLower(nameAttr.value), "csrf") || strings.Contains(strings.ToLower(nameAttr.value), "xsrf") {
				violations = append(violations, diagViolation{Kind: "csrf_token", Detail: "meta token tag"})
			}
		}
	}

	if diagCSSUrlRemoteRe.MatchString(withoutComments) || diagCSSImportRemoteRe.MatchString(withoutComments) {
		violations = append(violations, diagViolation{Kind: "remote_url", Detail: "remote CSS asset"})
	}

	// Scan HTML-entity-decoded text (including comments) for secrets and PII.
	decoded := html.UnescapeString(rawHTML)
	violations = append(violations, scanTextSecretsAndPII(decoded)...)
	return violations
}

// scanTextSecretsAndPII checks arbitrary text for secrets and PII patterns.
// Never echoes matched values in violation details.
func scanTextSecretsAndPII(text string) []diagViolation {
	var violations []diagViolation
	for _, p := range diagSecretPatterns {
		if p.re.MatchString(text) {
			violations = append(violations, diagViolation{Kind: "secret", Detail: "contains " + p.name + " pattern"})
		}
	}
	if diagSSNRe.MatchString(text) {
		violations = append(violations, diagViolation{Kind: "pii", Detail: "contains SSN-like pattern"})
	}
	if diagCreditCardRe.MatchString(text) {
		violations = append(violations, diagViolation{Kind: "pii", Detail: "contains credit-card-like pattern"})
	}
	for _, loc := range diagPhoneRe.FindAllStringIndex(text, -1) {
		if loc[0] > 0 && text[loc[0]-1] >= '0' && text[loc[0]-1] <= '9' {
			continue
		}
		if loc[1] < len(text) && text[loc[1]] >= '0' && text[loc[1]] <= '9' {
			continue
		}
		m := text[loc[0]:loc[1]]
		if !diagSynthetic555.MatchString(m) {
			violations = append(violations, diagViolation{Kind: "pii", Detail: "contains phone number pattern"})
			break
		}
	}
	for _, m := range diagEmailRe.FindAllString(text, -1) {
		if diagExampleEmail.MatchString(strings.ToLower(m)) {
			continue
		}
		violations = append(violations, diagViolation{Kind: "pii", Detail: "contains email address"})
		break
	}
	return violations
}

// diagFingerprintTagRe and trimJSSpace match sanitize-fixture.ts, as the whole fingerprint must.
var diagFingerprintTagRe = regexp.MustCompile(`(?i)<(form|input|select|textarea|fieldset|legend|button|div|span|ul)\b[^>]*>`)

// trimJSSpace is JavaScript's trim, which takes a byte order mark and leaves U+0085.
func trimJSSpace(s string) string {
	return strings.TrimFunc(s, func(r rune) bool { return r == '\uFEFF' || (r != '\u0085' && unicode.IsSpace(r)) })
}

// computeDiagnosticDOMFingerprint is computeDomFingerprint of
// extension/scripts/sanitize-fixture.ts: both write domFingerprint into the fixture
// manifest, so a page must get the same value from either. Change them together.
func computeDiagnosticDOMFingerprint(rawHTML string) string {
	withoutComments := diagHTMLCommentRe.ReplaceAllString(rawHTML, "")
	var controls []string
	for _, m := range diagFingerprintTagRe.FindAllStringSubmatch(withoutComments, -1) {
		attrs := parseHTMLTagAttrs(m[0])
		value := func(names ...string) string {
			for _, name := range names {
				if a, ok := findHTMLAttr(attrs, name); ok && a.hasValue {
					return a.value
				}
			}
			return ""
		}
		tagName := strings.ToLower(m[1])
		role := trimJSSpace(strings.ToLower(value("role")))
		interactive := value("contenteditable") == "true"
		switch tagName {
		case "form", "input", "select", "textarea", "fieldset":
			interactive = true
		}
		switch role {
		case "combobox", "listbox", "radiogroup", "radio", "checkbox", "switch":
			interactive = true
		}
		if !interactive {
			continue
		}
		typ := trimJSSpace(strings.ToLower(value("type")))
		if tagName == "input" && typ == "hidden" {
			continue
		}
		required := "0"
		if _, ok := findHTMLAttr(attrs, "required"); ok || value("aria-required") == "true" {
			required = "1"
		}
		controls = append(controls, strings.Join([]string{
			tagName, typ, role,
			trimJSSpace(value("name")),
			trimJSSpace(value("id")),
			trimJSSpace(value("aria-label")),
			trimJSSpace(value("data-automation-id", "data-qa", "data-testid", "data-ui")),
			required,
		}, "|"))
	}
	sum := sha256.Sum256([]byte(strings.Join(controls, "\n")))
	return hex.EncodeToString(sum[:])[:16]
}

// diagnosticScreener fails closed unless identifying-words.txt (with personal terms),
// live Jarvis contacts (when configured), letterhead terms (when configured), and
// bank identifying words are all loaded and compiled without overflow.
type diagnosticScreener struct {
	words          track.Words
	scrubber       *llmbackend.Scrubber
	jarvisScreened bool
	bankWordsCount int
}

func (e *env) loadDiagnosticScreener(ctx context.Context, cfg config.Config, cfgLoaded bool, bankWords []string) (*diagnosticScreener, error) {
	trackDir := track.Dir(cfg, e.stateDir)
	if !cfgLoaded {
		trackDir = filepath.Join(e.stateDir, "tracks")
	}
	words, err := track.LoadWords(trackDir)
	if err != nil {
		return nil, fmt.Errorf("diagnostic capture refused: identifying-words.txt is unreadable: %w", err)
	}
	if !words.Personal {
		return nil, errors.New("diagnostic capture refused: identifying-words.txt is missing or has no personal terms")
	}

	var letterhead []string
	if cfgLoaded {
		lh, err := cover.LetterheadScrubTermsStrict(cfg.KB.BaseSelection, cfg.KB.Bank)
		if err != nil {
			return nil, fmt.Errorf("diagnostic capture refused: letterhead terms unreadable: %w", err)
		}
		letterhead = lh
	}

	jarvisValues, err := loadJarvisContactMap(ctx)
	if err != nil {
		return nil, fmt.Errorf("diagnostic capture refused: %w", err)
	}
	jarvisTerms := jarvisContactStrings(jarvisValues)

	var cleanBank []string
	seen := map[string]bool{}
	for _, raw := range bankWords {
		s := strings.TrimSpace(raw)
		n := utf8.RuneCountInString(s)
		if n < minJarvisScrubRunes || n > maxJarvisScrubRunes {
			continue
		}
		key := strings.ToLower(s)
		if seen[key] {
			continue
		}
		seen[key] = true
		cleanBank = append(cleanBank, s)
	}

	var terms []string
	terms = append(terms, words.OwnerTerms()...)
	terms = append(terms, letterhead...)
	terms = append(terms, jarvisTerms...)
	terms = append(terms, cleanBank...)

	scrubber := llmbackend.NewScrubber(terms)
	if scrubber.Overflow() {
		return nil, errors.New("diagnostic capture refused: identifying-word list exceeded scrubber capacity")
	}

	return &diagnosticScreener{
		words:          words,
		scrubber:       scrubber,
		jarvisScreened: len(jarvisTerms) > 0,
		bankWordsCount: len(cleanBank),
	}, nil
}

func (s *diagnosticScreener) hasIdentifying(text string) bool {
	if text == "" {
		return false
	}
	if !utf8.ValidString(text) {
		return true
	}
	if len(s.words.Found(text)) > 0 {
		return true
	}
	return s.scrubber.MatchesOwner(text)
}

func screenJSONValueStrings(v any, check func(string) error) error {
	switch x := v.(type) {
	case string:
		return check(x)
	case []any:
		for _, item := range x {
			if err := screenJSONValueStrings(item, check); err != nil {
				return err
			}
		}
	case map[string]any:
		for k, val := range x {
			if err := check(k); err != nil {
				return err
			}
			if err := screenJSONValueStrings(val, check); err != nil {
				return err
			}
		}
	}
	return nil
}

func (e *env) runDiagnosticSupportBundle(ctx context.Context, at time.Time, runsLimit int, outDir string, asJSON bool) error {
	in := e.stdin
	if in == nil {
		in = os.Stdin
	}
	rawIn, err := io.ReadAll(io.LimitReader(in, maxDiagnosticStdinBytes+1))
	if err != nil {
		return e.reply(asJSON, nil, fmt.Errorf("support bundle: read diagnostic stdin: %w", err), nil)
	}
	if len(rawIn) > maxDiagnosticStdinBytes {
		return e.reply(asJSON, nil, fmt.Errorf("support bundle: diagnostic stdin exceeds %d bytes", maxDiagnosticStdinBytes), nil)
	}

	var payload diagnosticCaptureInput
	dec := json.NewDecoder(strings.NewReader(string(rawIn)))
	dec.DisallowUnknownFields()
	if err := dec.Decode(&payload); err != nil {
		return e.reply(asJSON, nil, fmt.Errorf("support bundle: invalid diagnostic JSON: %w", err), nil)
	}
	if payload.Version != diagnosticCaptureVersion {
		return e.reply(asJSON, nil, fmt.Errorf("support bundle: unsupported diagnostic version %d (want %d)", payload.Version, diagnosticCaptureVersion), nil)
	}
	if len(payload.HTML) == 0 || len(payload.HTML) > maxDiagnosticHTMLBytes {
		return e.reply(asJSON, nil, fmt.Errorf("support bundle: diagnostic HTML must be 1..%d bytes", maxDiagnosticHTMLBytes), nil)
	}
	if len(payload.Inventory) > maxDiagnosticInventoryRows {
		return e.reply(asJSON, nil, fmt.Errorf("support bundle: diagnostic inventory exceeds %d rows", maxDiagnosticInventoryRows), nil)
	}
	if payload.InventoryTotal < 0 {
		return e.reply(asJSON, nil, errors.New("support bundle: invalid diagnostic inventory_total"), nil)
	}
	if len(payload.Trace) > maxDiagnosticTraceBytes {
		return e.reply(asJSON, nil, fmt.Errorf("support bundle: diagnostic trace exceeds %d bytes", maxDiagnosticTraceBytes), nil)
	}
	if len(payload.Frames) > maxDiagnosticFrames {
		return e.reply(asJSON, nil, fmt.Errorf("support bundle: diagnostic frames exceed %d entries", maxDiagnosticFrames), nil)
	}
	framesOmitted := payload.FramesOmitted.total()
	if framesOmitted < 0 {
		return e.reply(asJSON, nil, errors.New("support bundle: invalid diagnostic frames_omitted"), nil)
	}
	if framesOmitted == 0 {
		payload.FramesOmitted = nil
	}
	if len(payload.BankIdentifyingWords) > maxDiagnosticBankWords {
		return e.reply(asJSON, nil, fmt.Errorf("support bundle: bank identifying words exceed %d entries", maxDiagnosticBankWords), nil)
	}

	portal := strings.ToLower(strings.TrimSpace(payload.Portal))
	if portal == "" {
		portal = "other"
	}
	if !diagPortalRe.MatchString(portal) {
		return e.reply(asJSON, nil, errors.New("support bundle: invalid diagnostic portal identifier"), nil)
	}
	host := strings.ToLower(strings.TrimSpace(payload.Host))
	if !diagHostRe.MatchString(host) {
		return e.reply(asJSON, nil, errors.New("support bundle: invalid diagnostic host"), nil)
	}

	var cfg config.Config
	_, cfgLoaded := e.collectSupportConfig(&cfg)

	screener, err := e.loadDiagnosticScreener(ctx, cfg, cfgLoaded, payload.BankIdentifyingWords)
	if err != nil {
		return e.reply(asJSON, nil, err, nil)
	}

	capturedAt := strings.TrimSpace(payload.CapturedAt)
	if capturedAt == "" {
		capturedAt = at.Format(time.RFC3339)
	}

	screenField := func(where, val string) error {
		if val == "" {
			return nil
		}
		if vs := scanTextSecretsAndPII(val); len(vs) > 0 {
			return fmt.Errorf("diagnostic capture refused: %s contains [%s] %s", where, vs[0].Kind, vs[0].Detail)
		}
		if screener.hasIdentifying(val) {
			return fmt.Errorf("diagnostic capture refused: %s contains identifying word(s)", where)
		}
		return nil
	}

	screenInventory := func(prefix string, rows []diagnosticFieldRow) error {
		for idx, row := range rows {
			if row.Cls != "standard" && (row.Label != "" || row.Name != "" || row.AutomationID != "" || row.Autocomplete != "") {
				return fmt.Errorf("diagnostic capture refused: %s[%d] withheld class carries text", prefix, idx)
			}
			for _, s := range []string{row.Kind, row.Widget, row.Cls, row.Label, row.Name, row.AutomationID, row.Autocomplete} {
				if err := screenField(prefix+"["+strconv.Itoa(idx)+"]", s); err != nil {
					return err
				}
			}
		}
		return nil
	}

	screenTrace := func(where string, raw json.RawMessage) (bool, json.RawMessage, error) {
		if len(raw) == 0 || strings.TrimSpace(string(raw)) == "null" {
			return false, json.RawMessage("null"), nil
		}
		var parsed any
		if err := json.Unmarshal(raw, &parsed); err != nil {
			return false, nil, fmt.Errorf("diagnostic capture refused: invalid %s JSON: %w", where, err)
		}
		if err := screenJSONValueStrings(parsed, func(s string) error { return screenField(where, s) }); err != nil {
			return false, nil, err
		}
		return true, raw, nil
	}

	// Sanitize top HTML and run all violation + identifying-word checks (fail closed).
	sanitizedHTML, _ := sanitizeDiagnosticHTML(payload.HTML, portal, host, capturedAt)
	if violations := scanDiagnosticViolations(sanitizedHTML); len(violations) > 0 {
		parts := make([]string, 0, len(violations))
		for _, v := range violations {
			parts = append(parts, fmt.Sprintf("[%s] %s", v.Kind, v.Detail))
		}
		return e.reply(asJSON, nil, fmt.Errorf("diagnostic capture refused: sanitized HTML failed validation (%d violation(s)): %s", len(violations), strings.Join(parts, "; ")), nil)
	}

	decodedHTML := html.UnescapeString(sanitizedHTML)
	if screener.hasIdentifying(decodedHTML) {
		return e.reply(asJSON, nil, errors.New("diagnostic capture refused: sanitized HTML still contains identifying word(s)"), nil)
	}
	if screener.hasIdentifying(host) || screener.hasIdentifying(portal) {
		return e.reply(asJSON, nil, errors.New("diagnostic capture refused: host or portal contains identifying word(s)"), nil)
	}

	if err := screenInventory("inventory", payload.Inventory); err != nil {
		return e.reply(asJSON, nil, err, nil)
	}

	hasTrace, traceRaw, err := screenTrace("attempt trace", payload.Trace)
	if err != nil {
		return e.reply(asJSON, nil, err, nil)
	}

	// Sanitize and screen every subframe (fail closed).
	totalHTMLBytes := len(payload.HTML)
	seenFrameIDs := map[int]bool{}
	var (
		frameHTMLFiles = map[string][]byte{}
		manifestFrames []diagnosticManifestFrame
		sectionFrames  []supportDiagnosticFrame
		invFrames      []diagnosticFrameInventory
		traceFrames    map[string]json.RawMessage
	)
	for i, f := range payload.Frames {
		if f.FrameID <= 0 {
			return e.reply(asJSON, nil, fmt.Errorf("support bundle: frames[%d] requires positive frame_id", i), nil)
		}
		if seenFrameIDs[f.FrameID] {
			return e.reply(asJSON, nil, fmt.Errorf("support bundle: duplicate frame_id %d", f.FrameID), nil)
		}
		seenFrameIDs[f.FrameID] = true
		if len(f.HTML) == 0 || len(f.HTML) > maxDiagnosticHTMLBytes {
			return e.reply(asJSON, nil, fmt.Errorf("support bundle: frames[%d] HTML must be 1..%d bytes", i, maxDiagnosticHTMLBytes), nil)
		}
		totalHTMLBytes += len(f.HTML)
		if totalHTMLBytes > maxDiagnosticTotalHTMLBytes {
			return e.reply(asJSON, nil, fmt.Errorf("support bundle: total diagnostic HTML exceeds %d bytes", maxDiagnosticTotalHTMLBytes), nil)
		}
		if len(f.Inventory) > maxDiagnosticInventoryRows {
			return e.reply(asJSON, nil, fmt.Errorf("support bundle: frames[%d] inventory exceeds %d rows", i, maxDiagnosticInventoryRows), nil)
		}
		if f.InventoryTotal < 0 {
			return e.reply(asJSON, nil, fmt.Errorf("support bundle: frames[%d] invalid inventory_total", i), nil)
		}
		if len(f.Trace) > maxDiagnosticTraceBytes {
			return e.reply(asJSON, nil, fmt.Errorf("support bundle: frames[%d] trace exceeds %d bytes", i, maxDiagnosticTraceBytes), nil)
		}
		fPortal := strings.ToLower(strings.TrimSpace(f.Portal))
		if fPortal == "" {
			fPortal = "other"
		}
		if !diagPortalRe.MatchString(fPortal) {
			return e.reply(asJSON, nil, fmt.Errorf("support bundle: frames[%d] invalid portal identifier", i), nil)
		}
		fHost := strings.ToLower(strings.TrimSpace(f.Host))
		if !diagHostRe.MatchString(fHost) {
			return e.reply(asJSON, nil, fmt.Errorf("support bundle: frames[%d] invalid host", i), nil)
		}
		if screener.hasIdentifying(fHost) || screener.hasIdentifying(fPortal) {
			return e.reply(asJSON, nil, fmt.Errorf("diagnostic capture refused: frames[%d] host or portal contains identifying word(s)", i), nil)
		}

		sanitizedFrameHTML, _ := sanitizeDiagnosticHTML(f.HTML, fPortal, fHost, capturedAt)
		if violations := scanDiagnosticViolations(sanitizedFrameHTML); len(violations) > 0 {
			parts := make([]string, 0, len(violations))
			for _, v := range violations {
				parts = append(parts, fmt.Sprintf("[%s] %s", v.Kind, v.Detail))
			}
			return e.reply(asJSON, nil, fmt.Errorf("diagnostic capture refused: frames[%d] sanitized HTML failed validation (%d violation(s)): %s", i, len(violations), strings.Join(parts, "; ")), nil)
		}
		if screener.hasIdentifying(html.UnescapeString(sanitizedFrameHTML)) {
			return e.reply(asJSON, nil, fmt.Errorf("diagnostic capture refused: frames[%d] sanitized HTML still contains identifying word(s)", i), nil)
		}
		if err := screenInventory(fmt.Sprintf("frames[%d].inventory", i), f.Inventory); err != nil {
			return e.reply(asJSON, nil, err, nil)
		}
		fHasTrace, fTraceRaw, err := screenTrace(fmt.Sprintf("frames[%d] attempt trace", i), f.Trace)
		if err != nil {
			return e.reply(asJSON, nil, err, nil)
		}

		frameFile := fmt.Sprintf("frame-%d.html", f.FrameID)
		frameFP := computeDiagnosticDOMFingerprint(sanitizedFrameHTML)
		fInvTotal := f.InventoryTotal
		if fInvTotal < len(f.Inventory) {
			fInvTotal = len(f.Inventory)
		}
		fInvTrunc := f.InventoryTruncated || fInvTotal > len(f.Inventory)
		fFields := f.Inventory
		if fFields == nil {
			fFields = []diagnosticFieldRow{}
		}

		frameHTMLFiles[frameFile] = []byte(sanitizedFrameHTML)
		manifestFrames = append(manifestFrames, diagnosticManifestFrame{
			FrameID:        f.FrameID,
			Portal:         fPortal,
			Host:           fHost,
			File:           frameFile,
			DOMFingerprint: frameFP,
		})
		sectionFrames = append(sectionFrames, supportDiagnosticFrame{
			FrameID:            f.FrameID,
			Portal:             fPortal,
			Host:               fHost,
			File:               frameFile,
			DOMFingerprint:     frameFP,
			InventoryCount:     len(f.Inventory),
			InventoryTotal:     fInvTotal,
			InventoryTruncated: fInvTrunc,
			HasTrace:           fHasTrace,
			HTMLTruncated:      f.HTMLTruncated,
		})
		invFrames = append(invFrames, diagnosticFrameInventory{
			FrameID:            f.FrameID,
			Portal:             fPortal,
			Host:               fHost,
			File:               frameFile,
			Fields:             fFields,
			InventoryTotal:     fInvTotal,
			InventoryTruncated: fInvTrunc,
		})
		if fHasTrace {
			if traceFrames == nil {
				traceFrames = map[string]json.RawMessage{}
			}
			traceFrames[strconv.Itoa(f.FrameID)] = fTraceRaw
		}
	}

	domFP := computeDiagnosticDOMFingerprint(sanitizedHTML)
	bundle := e.buildSupportBundle(at, runsLimit)
	if bundle.Redaction.FreeTextWithheld {
		return e.reply(asJSON, nil, errors.New("diagnostic capture refused: support bundle could not screen identifying words"), nil)
	}

	invTotal := payload.InventoryTotal
	if invTotal < len(payload.Inventory) {
		invTotal = len(payload.Inventory)
	}
	invTrunc := payload.InventoryTruncated || invTotal > len(payload.Inventory)

	bundle.DiagnosticCapture = &supportDiagnosticSection{
		Version:            diagnosticCaptureVersion,
		Portal:             portal,
		Host:               host,
		CapturedAt:         capturedAt,
		DOMFingerprint:     domFP,
		FixtureFile:        "fixture.html",
		InventoryFile:      "field-inventory.json",
		TraceFile:          "attempt-trace.json",
		ManifestFile:       "manifest.json",
		InventoryCount:     len(payload.Inventory),
		InventoryTotal:     invTotal,
		InventoryTruncated: invTrunc,
		HasTrace:           hasTrace,
		HTMLTruncated:      payload.HTMLTruncated,
		FramesTotal:        len(payload.Frames) + framesOmitted,
		FramesOmitted:      payload.FramesOmitted,
		Frames:             sectionFrames,
		JarvisScreened:     screener.jarvisScreened,
		BankWordsCount:     screener.bankWordsCount,
	}

	bundleJSON, err := json.MarshalIndent(bundle, "", "  ")
	if err != nil {
		return e.reply(asJSON, nil, fmt.Errorf("support bundle: encode bundle json: %w", err), nil)
	}
	bundleJSON = append(bundleJSON, '\n')

	invFile := diagnosticInventoryFile{
		Version:            diagnosticCaptureVersion,
		CapturedAt:         capturedAt,
		Portal:             portal,
		Host:               host,
		Fields:             payload.Inventory,
		InventoryTotal:     invTotal,
		InventoryTruncated: invTrunc,
		Frames:             invFrames,
	}
	if invFile.Fields == nil {
		invFile.Fields = []diagnosticFieldRow{}
	}
	invJSON, err := json.MarshalIndent(invFile, "", "  ")
	if err != nil {
		return e.reply(asJSON, nil, fmt.Errorf("support bundle: encode inventory json: %w", err), nil)
	}
	invJSON = append(invJSON, '\n')

	traceFile := diagnosticTraceFile{
		Version:    diagnosticCaptureVersion,
		CapturedAt: capturedAt,
		Portal:     portal,
		Host:       host,
		Trace:      traceRaw,
		Frames:     traceFrames,
	}
	traceJSON, err := json.MarshalIndent(traceFile, "", "  ")
	if err != nil {
		return e.reply(asJSON, nil, fmt.Errorf("support bundle: encode trace json: %w", err), nil)
	}
	traceJSON = append(traceJSON, '\n')

	datePart := capturedAt
	if len(datePart) >= 10 {
		datePart = datePart[:10]
	}
	manifest := diagnosticManifest{
		Version: 1,
		Fixtures: []diagnosticManifestEntry{
			{
				Portal:         portal,
				File:           "fixture.html",
				Host:           host,
				CapturedAt:     datePart,
				SanitizedBy:    "vani support bundle",
				SourceKind:     "real_capture",
				DOMFingerprint: domFP,
				Frames:         manifestFrames,
			},
		},
	}
	manifestJSON, err := json.MarshalIndent(manifest, "", "  ")
	if err != nil {
		return e.reply(asJSON, nil, fmt.Errorf("support bundle: encode manifest json: %w", err), nil)
	}
	manifestJSON = append(manifestJSON, '\n')

	destDir := strings.TrimSpace(outDir)
	if destDir == "" {
		destDir = filepath.Join(e.stateDir, "support", "vani-diagnostic-"+at.Format("20060102T150405Z"))
	}

	files := map[string][]byte{
		"support-bundle.json":  bundleJSON,
		"field-inventory.json": invJSON,
		"attempt-trace.json":   traceJSON,
		"fixture.html":         []byte(sanitizedHTML),
		"manifest.json":        manifestJSON,
	}
	for name, data := range frameHTMLFiles {
		files[name] = data
	}
	totalBytes, err := writeDiagnosticBundleDir(destDir, files)
	if err != nil {
		return e.reply(asJSON, nil, fmt.Errorf("support bundle: write diagnostic dir %s: %w", destDir, err), nil)
	}

	fileNames := make([]string, 0, len(files))
	for name := range files {
		fileNames = append(fileNames, name)
	}
	slices.Sort(fileNames)

	reply := supportBundleReply{
		Version:  supportBundleVersion,
		Path:     destDir,
		Dir:      destDir,
		Files:    fileNames,
		Bytes:    totalBytes,
		Warnings: bundle.Redaction.Warnings,
	}
	return e.reply(asJSON, reply, nil, func() {
		fmt.Fprintf(e.stdout, "wrote diagnostic archive: %s (%d bytes, %d files)\n", destDir, totalBytes, len(fileNames))
	})
}

func writeDiagnosticBundleDir(destDir string, files map[string][]byte) (int, error) {
	parent := filepath.Dir(destDir)
	if err := os.MkdirAll(parent, 0o700); err != nil {
		return 0, err
	}
	tmpDir, err := os.MkdirTemp(parent, ".vani-diag-*.tmp")
	if err != nil {
		return 0, err
	}
	cleanup := true
	defer func() {
		if cleanup {
			_ = os.RemoveAll(tmpDir)
		}
	}()
	if err := os.Chmod(tmpDir, 0o700); err != nil {
		return 0, err
	}
	total := 0
	for name, data := range files {
		p := filepath.Join(tmpDir, name)
		if err := os.WriteFile(p, data, 0o600); err != nil {
			return 0, err
		}
		total += len(data)
	}
	if err := os.Rename(tmpDir, destDir); err != nil {
		return 0, err
	}
	cleanup = false
	return total, nil
}

type supportImportFixtureReply struct {
	Version        int      `json:"version"`
	Slug           string   `json:"slug"`
	Portal         string   `json:"portal"`
	Host           string   `json:"host"`
	FixtureFile    string   `json:"fixture_file"`
	FrameFiles     []string `json:"frame_files,omitempty"`
	LabelsFile     string   `json:"labels_file"`
	FrameLabels    []string `json:"frame_labels_files,omitempty"`
	LabelsKept     []string `json:"labels_kept,omitempty"`
	ManifestFile   string   `json:"manifest_file"`
	DOMFingerprint string   `json:"dom_fingerprint"`
	FieldsCount    int      `json:"fields_count"`
	UnlabeledCount int      `json:"unlabeled_count"`
	Reminder       string   `json:"reminder"`
}

func isSafeBundleFilename(name string) bool {
	if name == "" || name == "." || name == ".." {
		return false
	}
	if strings.ContainsAny(name, `/\`) || strings.Contains(name, "..") {
		return false
	}
	return filepath.Base(name) == name
}

func readRegularFileBounded(path string, maxBytes int64) ([]byte, error) {
	info, err := os.Lstat(path)
	if err != nil {
		return nil, err
	}
	if !info.Mode().IsRegular() {
		return nil, fmt.Errorf("%s is not a regular file", filepath.Base(path))
	}
	if info.Size() > maxBytes {
		return nil, fmt.Errorf("%s exceeds %d bytes", filepath.Base(path), maxBytes)
	}
	return os.ReadFile(path)
}

func writeFixtureFileAtomic(dest string, data []byte) error {
	dir := filepath.Dir(dest)
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return err
	}
	tmp, err := os.CreateTemp(dir, ".vani-fixture-*.tmp")
	if err != nil {
		return err
	}
	tmpName := tmp.Name()
	cleanup := true
	defer func() {
		if cleanup {
			_ = os.Remove(tmpName)
		}
	}()
	if _, err := tmp.Write(data); err != nil {
		_ = tmp.Close()
		return err
	}
	if err := tmp.Chmod(0o644); err != nil {
		_ = tmp.Close()
		return err
	}
	if err := tmp.Close(); err != nil {
		return err
	}
	if err := os.Rename(tmpName, dest); err != nil {
		return err
	}
	cleanup = false
	return nil
}

// parseImportFixtureArgs allows `<bundle-dir>` to appear either before or after flags.
func parseImportFixtureArgs(fs *flag.FlagSet, args []string) (string, error) {
	var (
		flagArgs   []string
		positional []string
	)
	for i := 0; i < len(args); i++ {
		a := args[i]
		if a == "--" {
			positional = append(positional, args[i+1:]...)
			break
		}
		if strings.HasPrefix(a, "-") && a != "-" {
			flagArgs = append(flagArgs, a)
			name := strings.TrimLeft(a, "-")
			if !strings.Contains(name, "=") {
				if f := fs.Lookup(name); f != nil {
					type boolFlagger interface{ IsBoolFlag() bool }
					isBool := false
					if bf, ok := f.Value.(boolFlagger); ok && bf.IsBoolFlag() {
						isBool = true
					}
					if !isBool && i+1 < len(args) {
						i++
						flagArgs = append(flagArgs, args[i])
					}
				}
			}
			continue
		}
		positional = append(positional, a)
	}
	if err := fs.Parse(flagArgs); err != nil {
		if errors.Is(err, flag.ErrHelp) {
			return "", err
		}
		return "", usageError{err.Error()}
	}
	if len(positional) != 1 {
		return "", usagef("support import-fixture: expected <bundle-dir> and --slug <name>")
	}
	return strings.TrimSpace(positional[0]), nil
}

// scaffoldFieldLabel is the label to complete by hand for one captured field. ok is
// false for a field the capture carries no name or label for (every withheld one):
// a label without a matcher matches nothing, and an abstain label that matches
// nothing would count as a passed control.
func scaffoldFieldLabel(row diagnosticFieldRow) (label eval.FieldLabel, ok bool) {
	if row.Cls != "standard" || (strings.TrimSpace(row.Name) == "" && strings.TrimSpace(row.Label) == "") {
		return eval.FieldLabel{}, false
	}
	cat := eval.CategoryStandard
	if row.Kind == "file" {
		cat = eval.CategoryFileUpload
	}
	widget := ""
	if row.Widget != "" && row.Widget != "native" {
		widget = row.Widget
	}
	return eval.FieldLabel{
		MatchName:     row.Name,
		MatchLabel:    row.Label,
		Category:      cat,
		Widget:        widget,
		Expected:      []string{},
		Abstain:       false,
		Personal:      false,
		HeldOut:       false,
		ExpectedStage: eval.StageDeterministic,
	}, true
}

type fixturesManifestDoc struct {
	Version  int               `json:"version"`
	Fixtures []json.RawMessage `json:"fixtures"`
	Gates    []json.RawMessage `json:"gates,omitempty"`
}

func readFixturesManifest(manifestPath string) (fixturesManifestDoc, error) {
	doc := fixturesManifestDoc{Version: 1}
	existing, err := os.ReadFile(manifestPath)
	if errors.Is(err, os.ErrNotExist) {
		return doc, nil
	}
	if err != nil {
		return doc, err
	}
	if err := json.Unmarshal(existing, &doc); err != nil {
		return doc, fmt.Errorf("parse %s: %w", manifestPath, err)
	}
	if doc.Version == 0 {
		doc.Version = 1
	}
	return doc, nil
}

// indexOf is the position of the entry for file, or -1.
func (d fixturesManifestDoc) indexOf(file string) int {
	return slices.IndexFunc(d.Fixtures, func(raw json.RawMessage) bool {
		var probe struct {
			File string `json:"file"`
		}
		return json.Unmarshal(raw, &probe) == nil && probe.File == file
	})
}

// mergeManifestEntry encodes entry followed by the keys of old an import does not
// write (steps, sourceUrl), which were added by hand or by sanitize-fixture.ts.
func mergeManifestEntry(entry diagnosticManifestEntry, old json.RawMessage) (json.RawMessage, error) {
	encoded, err := json.Marshal(entry)
	if err != nil || old == nil {
		return encoded, err
	}
	var kept map[string]json.RawMessage
	if err := json.Unmarshal(old, &kept); err != nil {
		return nil, err
	}
	for _, k := range []string{"portal", "file", "host", "capturedAt", "sanitizedBy", "sourceKind", "domFingerprint", "frames"} {
		delete(kept, k)
	}
	encoded = encoded[:len(encoded)-1]
	for _, k := range slices.Sorted(maps.Keys(kept)) {
		name, err := json.Marshal(k)
		if err != nil {
			return nil, err
		}
		encoded = slices.Concat(encoded, []byte{','}, name, []byte{':'}, kept[k])
	}
	return append(encoded, '}'), nil
}

// upsertFixturesManifest writes entry over the one for the same file, or adds it.
// The caller holds the manifest lock.
func upsertFixturesManifest(manifestPath string, newEntry diagnosticManifestEntry) error {
	doc, err := readFixturesManifest(manifestPath)
	if err != nil {
		return err
	}
	i := doc.indexOf(newEntry.File)
	var old json.RawMessage
	if i >= 0 {
		old = doc.Fixtures[i]
	}
	encoded, err := mergeManifestEntry(newEntry, old)
	if err != nil {
		return err
	}
	if i >= 0 {
		doc.Fixtures[i] = encoded
	} else {
		doc.Fixtures = append(doc.Fixtures, encoded)
	}
	// Other entries are written back as they were: "&" in a step name stays "&".
	var out bytes.Buffer
	enc := json.NewEncoder(&out)
	enc.SetEscapeHTML(false)
	enc.SetIndent("", "  ")
	if err := enc.Encode(doc); err != nil {
		return err
	}
	return writeFixtureFileAtomic(manifestPath, out.Bytes())
}

// lockFixturesManifest takes the lock file sanitize-fixture.ts takes, waiting up to
// fixturesLockWait for another tool to finish. unlock removes it.
func lockFixturesManifest(manifestPath string) (unlock func(), err error) {
	if err := os.MkdirAll(filepath.Dir(manifestPath), 0o755); err != nil {
		return nil, err
	}
	lockPath := manifestPath + ".lock"
	deadline := time.Now().Add(fixturesLockWait)
	for {
		f, err := os.OpenFile(lockPath, os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0o644)
		if err == nil {
			_ = f.Close()
			return func() { _ = os.Remove(lockPath) }, nil
		}
		if !errors.Is(err, os.ErrExist) {
			return nil, err
		}
		if time.Now().After(deadline) {
			return nil, fmt.Errorf("%s is held by another tool; remove it if none is running", lockPath)
		}
		time.Sleep(20 * time.Millisecond)
	}
}

var fixturesLockWait = 5 * time.Second

func (e *env) cmdSupportImportFixture(args []string) error {
	fs := e.newFlags("support import-fixture")
	slugFlag := fs.String("slug", "", "fixture slug (e.g. workday-acme-2026-12)")
	fixturesDirFlag := fs.String("fixtures-dir", filepath.Join("extension", "test", "fixtures"), "destination fixtures directory")
	portalFlag := fs.String("portal", "", "optional portal identifier override")
	bankWordsFlag := fs.String("bank-words", "", "optional newline-delimited bank identifying words file for extra screening")
	force := fs.Bool("force", false, "replace an existing fixture's HTML and manifest entry (its labels files, steps and other hand-written keys are kept)")
	asJSON := e.jsonFlag(fs, "one JSON object on stdout")

	bundleDir, err := parseImportFixtureArgs(fs, args)
	if err != nil {
		return err
	}
	slug := strings.TrimSpace(*slugFlag)
	if !diagSlugRe.MatchString(slug) {
		return usagef("support import-fixture: --slug must match %s", diagSlugRe.String())
	}
	fixturesDir := strings.TrimSpace(*fixturesDirFlag)
	if fixturesDir == "" {
		return usagef("support import-fixture: --fixtures-dir must not be empty")
	}

	var bankWords []string
	if bwPath := strings.TrimSpace(*bankWordsFlag); bwPath != "" {
		rawBW, err := readRegularFileBounded(bwPath, 1024*1024)
		if err != nil {
			return e.reply(*asJSON, nil, fmt.Errorf("support import-fixture: read --bank-words: %w", err), nil)
		}
		for _, line := range strings.Split(string(rawBW), "\n") {
			if s := strings.TrimSpace(line); s != "" {
				bankWords = append(bankWords, s)
			}
		}
		if len(bankWords) > maxDiagnosticBankWords {
			return e.reply(*asJSON, nil, fmt.Errorf("support import-fixture: bank words exceed %d entries", maxDiagnosticBankWords), nil)
		}
	}

	var cfg config.Config
	_, cfgLoaded := e.collectSupportConfig(&cfg)
	screener, err := e.loadDiagnosticScreener(context.Background(), cfg, cfgLoaded, bankWords)
	if err != nil {
		return e.reply(*asJSON, nil, err, nil)
	}

	manifestBytes, err := readRegularFileBounded(filepath.Join(bundleDir, "manifest.json"), 512*1024)
	if err != nil {
		return e.reply(*asJSON, nil, fmt.Errorf("support import-fixture: read bundle manifest.json: %w", err), nil)
	}
	var bundleManifest diagnosticManifest
	if err := json.Unmarshal(manifestBytes, &bundleManifest); err != nil {
		return e.reply(*asJSON, nil, fmt.Errorf("support import-fixture: invalid bundle manifest.json: %w", err), nil)
	}
	if len(bundleManifest.Fixtures) == 0 {
		return e.reply(*asJSON, nil, errors.New("support import-fixture: bundle manifest.json has no fixtures"), nil)
	}
	srcEntry := bundleManifest.Fixtures[0]
	if !isSafeBundleFilename(srcEntry.File) || !strings.HasSuffix(strings.ToLower(srcEntry.File), ".html") {
		return e.reply(*asJSON, nil, errors.New("support import-fixture: invalid fixture filename in bundle manifest"), nil)
	}

	portal := strings.ToLower(strings.TrimSpace(*portalFlag))
	if portal == "" {
		portal = strings.ToLower(strings.TrimSpace(srcEntry.Portal))
	}
	if portal == "" {
		portal = "other"
	}
	if !diagPortalRe.MatchString(portal) {
		return e.reply(*asJSON, nil, errors.New("support import-fixture: invalid portal identifier"), nil)
	}
	host := strings.ToLower(strings.TrimSpace(srcEntry.Host))
	if !diagHostRe.MatchString(host) {
		return e.reply(*asJSON, nil, errors.New("support import-fixture: invalid host in bundle manifest"), nil)
	}
	if screener.hasIdentifying(host) || screener.hasIdentifying(portal) {
		return e.reply(*asJSON, nil, errors.New("diagnostic capture refused: bundle host or portal contains identifying word(s)"), nil)
	}

	topHTMLBytes, err := readRegularFileBounded(filepath.Join(bundleDir, srcEntry.File), maxDiagnosticHTMLBytes)
	if err != nil {
		return e.reply(*asJSON, nil, fmt.Errorf("support import-fixture: read %s: %w", srcEntry.File, err), nil)
	}
	topHTML := string(topHTMLBytes)
	if violations := scanDiagnosticViolations(topHTML); len(violations) > 0 {
		parts := make([]string, 0, len(violations))
		for _, v := range violations {
			parts = append(parts, fmt.Sprintf("[%s] %s", v.Kind, v.Detail))
		}
		return e.reply(*asJSON, nil, fmt.Errorf("diagnostic capture refused: %s failed validation (%d violation(s)): %s", srcEntry.File, len(violations), strings.Join(parts, "; ")), nil)
	}
	if screener.hasIdentifying(html.UnescapeString(topHTML)) {
		return e.reply(*asJSON, nil, fmt.Errorf("diagnostic capture refused: %s contains identifying word(s)", srcEntry.File), nil)
	}

	if len(srcEntry.Frames) > maxDiagnosticFrames {
		return e.reply(*asJSON, nil, fmt.Errorf("support import-fixture: bundle has more than %d frames", maxDiagnosticFrames), nil)
	}
	type checkedFrame struct {
		meta diagnosticManifestFrame
		html []byte
		dest string
	}
	var framesToWrite []checkedFrame
	seenFrames := map[int]bool{}
	for idx, fr := range srcEntry.Frames {
		if fr.FrameID <= 0 || seenFrames[fr.FrameID] {
			return e.reply(*asJSON, nil, fmt.Errorf("support import-fixture: invalid or duplicate frameId in bundle manifest[%d]", idx), nil)
		}
		seenFrames[fr.FrameID] = true
		if !isSafeBundleFilename(fr.File) || !strings.HasSuffix(strings.ToLower(fr.File), ".html") {
			return e.reply(*asJSON, nil, fmt.Errorf("support import-fixture: invalid frame filename in bundle manifest[%d]", idx), nil)
		}
		fPortal := strings.ToLower(strings.TrimSpace(fr.Portal))
		if fPortal == "" {
			fPortal = "other"
		}
		fHost := strings.ToLower(strings.TrimSpace(fr.Host))
		if !diagPortalRe.MatchString(fPortal) || !diagHostRe.MatchString(fHost) {
			return e.reply(*asJSON, nil, fmt.Errorf("support import-fixture: invalid frame portal/host in bundle manifest[%d]", idx), nil)
		}
		if screener.hasIdentifying(fHost) || screener.hasIdentifying(fPortal) {
			return e.reply(*asJSON, nil, fmt.Errorf("diagnostic capture refused: frame %d host or portal contains identifying word(s)", fr.FrameID), nil)
		}
		frBytes, err := readRegularFileBounded(filepath.Join(bundleDir, fr.File), maxDiagnosticHTMLBytes)
		if err != nil {
			return e.reply(*asJSON, nil, fmt.Errorf("support import-fixture: read %s: %w", fr.File, err), nil)
		}
		frHTML := string(frBytes)
		if violations := scanDiagnosticViolations(frHTML); len(violations) > 0 {
			parts := make([]string, 0, len(violations))
			for _, v := range violations {
				parts = append(parts, fmt.Sprintf("[%s] %s", v.Kind, v.Detail))
			}
			return e.reply(*asJSON, nil, fmt.Errorf("diagnostic capture refused: %s failed validation (%d violation(s)): %s", fr.File, len(violations), strings.Join(parts, "; ")), nil)
		}
		if screener.hasIdentifying(html.UnescapeString(frHTML)) {
			return e.reply(*asJSON, nil, fmt.Errorf("diagnostic capture refused: %s contains identifying word(s)", fr.File), nil)
		}
		destName := fmt.Sprintf("%s-frame-%d.html", slug, fr.FrameID)
		framesToWrite = append(framesToWrite, checkedFrame{
			meta: diagnosticManifestFrame{
				FrameID:        fr.FrameID,
				Portal:         fPortal,
				Host:           fHost,
				File:           destName,
				DOMFingerprint: computeDiagnosticDOMFingerprint(frHTML),
			},
			html: frBytes,
			dest: destName,
		})
	}

	invBytes, err := readRegularFileBounded(filepath.Join(bundleDir, "field-inventory.json"), 2*1024*1024)
	if err != nil {
		return e.reply(*asJSON, nil, fmt.Errorf("support import-fixture: read field-inventory.json: %w", err), nil)
	}
	var inv diagnosticInventoryFile
	if err := json.Unmarshal(invBytes, &inv); err != nil {
		return e.reply(*asJSON, nil, fmt.Errorf("support import-fixture: invalid field-inventory.json: %w", err), nil)
	}
	if len(inv.Fields) > maxDiagnosticInventoryRows {
		return e.reply(*asJSON, nil, fmt.Errorf("support import-fixture: field inventory exceeds %d rows", maxDiagnosticInventoryRows), nil)
	}

	screenInvRows := func(prefix string, rows []diagnosticFieldRow) error {
		for idx, row := range rows {
			if row.Cls != "standard" && (row.Label != "" || row.Name != "" || row.AutomationID != "" || row.Autocomplete != "") {
				return fmt.Errorf("diagnostic capture refused: %s[%d] withheld class carries text", prefix, idx)
			}
			for _, s := range []string{row.Kind, row.Widget, row.Cls, row.Label, row.Name, row.AutomationID, row.Autocomplete} {
				if s == "" {
					continue
				}
				if vs := scanTextSecretsAndPII(s); len(vs) > 0 {
					return fmt.Errorf("diagnostic capture refused: %s[%d] contains [%s] %s", prefix, idx, vs[0].Kind, vs[0].Detail)
				}
				if screener.hasIdentifying(s) {
					return fmt.Errorf("diagnostic capture refused: %s[%d] contains identifying word(s)", prefix, idx)
				}
			}
		}
		return nil
	}
	if err := screenInvRows("inventory", inv.Fields); err != nil {
		return e.reply(*asJSON, nil, err, nil)
	}
	for i, fi := range inv.Frames {
		if len(fi.Fields) > maxDiagnosticInventoryRows {
			return e.reply(*asJSON, nil, fmt.Errorf("support import-fixture: frame[%d] inventory exceeds %d rows", i, maxDiagnosticInventoryRows), nil)
		}
		if err := screenInvRows(fmt.Sprintf("frames[%d].inventory", i), fi.Fields); err != nil {
			return e.reply(*asJSON, nil, err, nil)
		}
	}

	// One labels file per HTML file: the eval harness serves a fixture's own HTML only, so
	// a frame's field under the top fixture would score as missing.
	topFileName := slug + ".html"
	labelsName := func(htmlName string) string { return strings.TrimSuffix(htmlName, ".html") + ".labels.json" }
	labelsFileName := labelsName(topFileName)
	labelFiles := map[string][]byte{}
	fieldsCount, unlabeled := 0, 0
	addLabels := func(htmlName, portal, host string, rows []diagnosticFieldRow) error {
		labels := make([]eval.FieldLabel, 0, len(rows))
		for _, row := range rows {
			if lbl, ok := scaffoldFieldLabel(row); ok {
				labels = append(labels, lbl)
			} else {
				unlabeled++
			}
		}
		fieldsCount += len(labels)
		encoded, err := json.MarshalIndent(eval.GroundTruthFile{Version: 1, Portal: portal, Fixture: htmlName, Host: host, Fields: labels}, "", "  ")
		labelFiles[labelsName(htmlName)] = append(encoded, '\n')
		return err
	}
	if err := addLabels(topFileName, portal, host, inv.Fields); err != nil {
		return e.reply(*asJSON, nil, fmt.Errorf("support import-fixture: encode labels: %w", err), nil)
	}
	var frameLabels []string
	for _, fr := range framesToWrite {
		var rows []diagnosticFieldRow
		if at := slices.IndexFunc(inv.Frames, func(fi diagnosticFrameInventory) bool { return fi.FrameID == fr.meta.FrameID }); at >= 0 {
			rows = inv.Frames[at].Fields
		}
		if len(rows) == 0 {
			continue
		}
		if err := addLabels(fr.dest, fr.meta.Portal, fr.meta.Host, rows); err != nil {
			return e.reply(*asJSON, nil, fmt.Errorf("support import-fixture: encode labels: %w", err), nil)
		}
		frameLabels = append(frameLabels, labelsName(fr.dest))
	}

	// All fail-closed checks passed. Under the manifest lock, refuse to replace a fixture
	// without --force, then write HTML files, manifest.json and the labels to complete.
	manifestPath := filepath.Join(fixturesDir, "manifest.json")
	unlock, err := lockFixturesManifest(manifestPath)
	if err != nil {
		return e.reply(*asJSON, nil, fmt.Errorf("support import-fixture: lock manifest: %w", err), nil)
	}
	defer unlock()
	exists := func(name string) (bool, error) {
		_, err := os.Lstat(filepath.Join(fixturesDir, name))
		if errors.Is(err, os.ErrNotExist) {
			return false, nil
		}
		return err == nil, err
	}
	if !*force {
		current, err := readFixturesManifest(manifestPath)
		if err != nil {
			return e.reply(*asJSON, nil, fmt.Errorf("support import-fixture: read manifest: %w", err), nil)
		}
		if current.indexOf(topFileName) >= 0 {
			return e.reply(*asJSON, nil, fmt.Errorf("support import-fixture: manifest.json already has %s; pick another --slug, or pass --force to replace its HTML", topFileName), nil)
		}
		names := []string{topFileName, labelsFileName}
		for _, fr := range framesToWrite {
			names = append(names, fr.dest, labelsName(fr.dest))
		}
		for _, name := range names {
			found, err := exists(name)
			if err != nil {
				return e.reply(*asJSON, nil, fmt.Errorf("support import-fixture: check %s: %w", name, err), nil)
			}
			if found {
				return e.reply(*asJSON, nil, fmt.Errorf("support import-fixture: %s already exists; pick another --slug, or pass --force to replace its HTML", name), nil)
			}
		}
	}

	topDest := filepath.Join(fixturesDir, topFileName)
	if err := writeFixtureFileAtomic(topDest, topHTMLBytes); err != nil {
		return e.reply(*asJSON, nil, fmt.Errorf("support import-fixture: write %s: %w", topDest, err), nil)
	}
	var (
		writtenFrames []string
		manifestFrs   []diagnosticManifestFrame
	)
	for _, fr := range framesToWrite {
		frDest := filepath.Join(fixturesDir, fr.dest)
		if err := writeFixtureFileAtomic(frDest, fr.html); err != nil {
			return e.reply(*asJSON, nil, fmt.Errorf("support import-fixture: write %s: %w", frDest, err), nil)
		}
		writtenFrames = append(writtenFrames, fr.dest)
		manifestFrs = append(manifestFrs, fr.meta)
	}

	domFP := computeDiagnosticDOMFingerprint(topHTML)
	capturedDate := strings.TrimSpace(srcEntry.CapturedAt)
	if len(capturedDate) >= 10 {
		capturedDate = capturedDate[:10]
	}
	if capturedDate == "" {
		capturedDate = now().UTC().Format("2006-01-02")
	}

	newManifestEntry := diagnosticManifestEntry{
		Portal:         portal,
		File:           topFileName,
		Host:           host,
		CapturedAt:     capturedDate,
		SanitizedBy:    "vani support import-fixture",
		SourceKind:     "real_capture",
		DOMFingerprint: domFP,
		Frames:         manifestFrs,
	}
	if err := upsertFixturesManifest(manifestPath, newManifestEntry); err != nil {
		return e.reply(*asJSON, nil, fmt.Errorf("support import-fixture: update manifest: %w", err), nil)
	}

	// An existing labels file holds expected values written by hand: it is never replaced.
	var labelsKept []string
	for _, name := range append([]string{labelsFileName}, frameLabels...) {
		found, err := exists(name)
		if err != nil {
			return e.reply(*asJSON, nil, fmt.Errorf("support import-fixture: check %s: %w", name, err), nil)
		}
		if found {
			labelsKept = append(labelsKept, name)
			continue
		}
		if err := writeFixtureFileAtomic(filepath.Join(fixturesDir, name), labelFiles[name]); err != nil {
			return e.reply(*asJSON, nil, fmt.Errorf("support import-fixture: write %s: %w", name, err), nil)
		}
	}
	labelsPath := filepath.Join(fixturesDir, labelsFileName)

	reminder := fmt.Sprintf("Review all imported HTML text by hand and populate expected values in %s before committing fixtures.", strings.Join(append([]string{labelsPath}, frameLabels...), ", "))
	if unlabeled > 0 {
		reminder += fmt.Sprintf(" %d field(s) have no label row because the capture withholds their names (self-ID, passwords) or they have none: add each by hand with a match_name or match_label from the HTML, and abstain: true where Vani must not fill it.", unlabeled)
	}
	if len(frameLabels) > 0 {
		reminder += " The eval harness does not load frame files yet, so frame labels are not scored."
	}
	if len(labelsKept) > 0 {
		reminder += " Existing labels were kept, not regenerated: check them against the new HTML."
	}
	reply := supportImportFixtureReply{
		Version:        1,
		Slug:           slug,
		Portal:         portal,
		Host:           host,
		FixtureFile:    topDest,
		FrameFiles:     writtenFrames,
		LabelsFile:     labelsPath,
		FrameLabels:    frameLabels,
		LabelsKept:     labelsKept,
		ManifestFile:   manifestPath,
		DOMFingerprint: domFP,
		FieldsCount:    fieldsCount,
		UnlabeledCount: unlabeled,
		Reminder:       reminder,
	}
	return e.reply(*asJSON, reply, nil, func() {
		fmt.Fprintf(e.stdout, "imported fixture: %s (portal=%s host=%s domFingerprint=%s)\n", topDest, portal, host, domFP)
		if len(writtenFrames) > 0 {
			fmt.Fprintf(e.stdout, "subframes: %s\n", strings.Join(writtenFrames, ", "))
		}
		if len(labelsKept) > 0 {
			fmt.Fprintf(e.stdout, "labels kept: %s\n", strings.Join(labelsKept, ", "))
		}
		fmt.Fprintf(e.stdout, "labels scaffold: %s (%d fields, %d need a hand-written matcher)\n", labelsPath, fieldsCount, unlabeled)
		fmt.Fprintf(e.stdout, "manifest updated: %s\n", manifestPath)
		fmt.Fprintf(e.stdout, "REMINDER: %s\n", reminder)
	})
}
