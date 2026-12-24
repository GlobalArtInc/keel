package solver

import (
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/base64"
	"encoding/json"
	"encoding/pem"
	"fmt"
	"math/big"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/cert-manager/cert-manager/pkg/acme/webhook/apis/acme/v1alpha1"
	corev1 "k8s.io/api/core/v1"
	extapi "k8s.io/apiextensions-apiserver/pkg/apis/apiextensions/v1"
	metav1 "k8s.io/apimachinery/pkg/apis/meta/v1"
	"k8s.io/client-go/kubernetes/fake"
)

const (
	testToken     = "kat_01J9SECRETSECRETSECRET"
	testNamespace = "cert-manager"
	zoneA         = "01J9Q3W6B1R8N5X2K4T7M0V9Z1"
	zoneB         = "01J9Q3W6B1R8N5X2K4T7M0V9Z2"
)

type fakeKeel struct {
	mu       sync.Mutex
	zones    []zone
	records  []record
	cap      int
	next     int
	calls    map[string]int
	creates  []recordParams
	failWith string
	huge     bool
	vanish   func(f *fakeKeel)
	filters  [][]string
	bad      []string
}

func chain(names []string) bool {
	if len(names) == 0 || strings.Contains(names[len(names)-1], ".") {
		return false
	}
	for i := 1; i < len(names); i++ {
		_, rest, ok := strings.Cut(names[i-1], ".")
		if !ok || rest != names[i] {
			return false
		}
	}
	return true
}

func (f *fakeKeel) query(r *http.Request) (listQuery, string) {
	var query listQuery
	if err := json.NewDecoder(r.Body).Decode(&query); err != nil {
		return query, "list query does not decode"
	}
	if query.Page < 1 || query.PageSize < 1 {
		return query, "page or pageSize missing"
	}
	return query, ""
}

func (f *fakeKeel) zoneQuery(query listQuery) string {
	if len(query.Filters) != 1 || query.Filters[0].Key != "name" || !chain(query.Filters[0].Value) {
		return "dns.zone.list without a name filter of every suffix"
	}
	f.filters = append(f.filters, query.Filters[0].Value)
	return ""
}

func (f *fakeKeel) recordQuery(query listQuery) string {
	known := false
	for _, z := range f.zones {
		known = known || z.ID == query.Scope["zone_id"]
	}
	if !known || query.Search == "" || strings.Contains(query.Search, `"`) {
		return "dns.record.list without scope.zone_id of a zone or without search"
	}
	return ""
}

func (f *fakeKeel) reject(w http.ResponseWriter, problem string) {
	f.bad = append(f.bad, problem)
	refuse(w, http.StatusUnprocessableEntity, "validation")
}

func (f *fakeKeel) id() string {
	f.next++
	return fmt.Sprintf("01J9R%021d", f.next)
}

func (f *fakeKeel) add(zoneID, kind, name, value string) string {
	f.mu.Lock()
	defer f.mu.Unlock()
	id := f.id()
	f.records = append(f.records, record{ID: id, ZoneID: zoneID, Type: kind, Name: name, Value: value})
	return id
}

func (f *fakeKeel) with(read func()) {
	f.mu.Lock()
	defer f.mu.Unlock()
	read()
}

func (f *fakeKeel) called(function string) int {
	f.mu.Lock()
	defer f.mu.Unlock()
	return f.calls[function]
}

func (f *fakeKeel) rows() []record {
	f.mu.Lock()
	defer f.mu.Unlock()
	return append([]record(nil), f.records...)
}

func (f *fakeKeel) values(zoneID, name string) []string {
	f.mu.Lock()
	defer f.mu.Unlock()
	var values []string
	for _, row := range f.records {
		if row.ZoneID == zoneID && row.Name == name && row.Type == typeTXT {
			values = append(values, row.Value)
		}
	}
	return values
}

func reply(w http.ResponseWriter, status int, body any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(body)
}

func refuse(w http.ResponseWriter, status int, code string) {
	reply(w, status, map[string]any{"ok": false, "error": map[string]any{
		"code": code, "key": "keel.error." + code, "requestId": "req-test",
	}})
}

func paged[T any](w http.ResponseWriter, rows []T, query listQuery, limit int) {
	size := query.PageSize
	if limit > 0 && size > limit {
		size = limit
	}
	start := (query.Page - 1) * size
	end := start + size
	if start > len(rows) {
		start = len(rows)
	}
	if end > len(rows) {
		end = len(rows)
	}
	reply(w, http.StatusOK, map[string]any{"ok": true, "data": map[string]any{
		"data": rows[start:end], "total": len(rows),
	}})
}

func (f *fakeKeel) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	f.mu.Lock()
	defer f.mu.Unlock()
	if r.Header.Get("Authorization") != "Bearer "+testToken {
		refuse(w, http.StatusUnauthorized, "unauthenticated")
		return
	}
	function := strings.TrimPrefix(r.URL.Path, "/api/v1/call/")
	f.calls[function]++
	if f.failWith != "" {
		refuse(w, http.StatusForbidden, f.failWith)
		return
	}
	switch function {
	case zoneList:
		query, problem := f.query(r)
		if problem == "" {
			problem = f.zoneQuery(query)
		}
		if problem != "" {
			f.reject(w, problem)
			return
		}
		if f.huge {
			reply(w, http.StatusOK, map[string]any{"ok": true, "data": map[string]any{
				"data": []zone{}, "total": 0, "notes": []string{strings.Repeat("x", answerLimit)},
			}})
			return
		}
		paged(w, f.zones, query, f.cap)
	case recordList:
		query, problem := f.query(r)
		if problem == "" {
			problem = f.recordQuery(query)
		}
		if problem != "" {
			f.reject(w, problem)
			return
		}
		paged(w, f.records, query, f.cap)
	case recordCreate:
		var params recordParams
		_ = json.NewDecoder(r.Body).Decode(&params)
		f.creates = append(f.creates, params)
		value := params.Value
		if !strings.HasPrefix(value, `"`) {
			value = `"` + value + `"`
		}
		row := record{ID: f.id(), ZoneID: params.Zone, Type: params.Type, Name: params.Name, Value: value}
		f.records = append(f.records, row)
		reply(w, http.StatusOK, map[string]any{"ok": true, "data": row})
	case recordDelete:
		var params deleteParams
		_ = json.NewDecoder(r.Body).Decode(&params)
		if f.vanish != nil {
			f.vanish(f)
			f.vanish = nil
		}
		drop := map[string]bool{}
		for _, id := range params.IDs {
			drop[id] = true
		}
		var kept []record
		for _, row := range f.records {
			if !drop[row.ID] {
				kept = append(kept, row)
			}
		}
		removed := len(f.records) - len(kept)
		if removed != len(drop) {
			refuse(w, http.StatusNotFound, "not_found")
			return
		}
		f.records = kept
		reply(w, http.StatusOK, map[string]any{"ok": true, "data": map[string]any{"deleted": removed}})
	default:
		refuse(w, http.StatusNotFound, "not_found")
	}
}

func pemOf(der []byte) string {
	return base64.StdEncoding.EncodeToString(pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: der}))
}

func start(t *testing.T, zones ...zone) (*fakeKeel, *httptest.Server) {
	t.Helper()
	fake := &fakeKeel{zones: zones, calls: map[string]int{}}
	server := httptest.NewTLSServer(fake)
	t.Cleanup(func() {
		server.Close()
		fake.with(func() {
			if len(fake.bad) != 0 {
				t.Errorf("malformed requests: %v", fake.bad)
			}
		})
	})
	return fake, server
}

func solver(t *testing.T) *Solver {
	t.Helper()
	secret := &corev1.Secret{
		ObjectMeta: metav1.ObjectMeta{Name: "keel-token", Namespace: testNamespace},
		Data:       map[string][]byte{"token": []byte("  " + testToken + "\n")},
	}
	return &Solver{kube: fake.NewClientset(secret)}
}

func request(t *testing.T, server *httptest.Server, fqdn, key string, extra map[string]any) *v1alpha1.ChallengeRequest {
	t.Helper()
	cfg := map[string]any{
		"url":            server.URL,
		"tokenSecretRef": map[string]string{"name": "keel-token", "key": "token"},
		"caBundle":       pemOf(server.Certificate().Raw),
	}
	for name, value := range extra {
		cfg[name] = value
	}
	raw, err := json.Marshal(cfg)
	if err != nil {
		t.Fatal(err)
	}
	return &v1alpha1.ChallengeRequest{
		ResolvedFQDN:      fqdn,
		Key:               key,
		ResourceNamespace: testNamespace,
		Config:            &extapi.JSON{Raw: raw},
	}
}

func TestPresentPicksTheLongestZone(t *testing.T) {
	fake, server := start(t, zone{ID: zoneA, Name: "example.com"}, zone{ID: zoneB, Name: "sub.example.com"})
	if err := solver(t).Present(request(t, server, "_acme-challenge.www.Sub.example.com.", "key-1", nil)); err != nil {
		t.Fatal(err)
	}
	want := recordParams{Zone: zoneB, Type: typeTXT, Name: "_acme-challenge.www", Value: `"key-1"`, TTL: 60}
	suffixes := "_acme-challenge.www.sub.example.com www.sub.example.com sub.example.com example.com com"
	fake.with(func() {
		if len(fake.creates) != 1 || fake.creates[0] != want {
			t.Errorf("creates = %+v, want %+v", fake.creates, want)
		}
		if len(fake.filters) != 1 || strings.Join(fake.filters[0], " ") != suffixes {
			t.Errorf("zone filters = %v, want %s", fake.filters, suffixes)
		}
	})
}

func TestPresentCreatesAtTheApex(t *testing.T) {
	fake, server := start(t, zone{ID: zoneA, Name: "example.com"})
	if err := solver(t).Present(request(t, server, "example.com.", "key-1", map[string]any{"ttl": 120})); err != nil {
		t.Fatal(err)
	}
	want := recordParams{Zone: zoneA, Type: typeTXT, Name: apex, Value: `"key-1"`, TTL: 120}
	fake.with(func() {
		if len(fake.creates) != 1 || fake.creates[0] != want {
			t.Errorf("creates = %+v, want %+v", fake.creates, want)
		}
	})
}

func TestPresentDoesNotTakeASimilarNameForTheZone(t *testing.T) {
	fake, server := start(t, zone{ID: zoneA, Name: "notexample.com"})
	err := solver(t).Present(request(t, server, "_acme-challenge.example.com.", "key-1", nil))
	if err == nil || !strings.Contains(err.Error(), "_acme-challenge.example.com") {
		t.Fatalf("err = %v, want a missing zone naming the FQDN", err)
	}
	if fake.called(recordCreate) != 0 {
		t.Fatal("a record was created in a zone that does not hold the name")
	}
}

func TestPresentTwiceCreatesOnce(t *testing.T) {
	fake, server := start(t, zone{ID: zoneA, Name: "example.com"})
	s := solver(t)
	for range 2 {
		if err := s.Present(request(t, server, "_acme-challenge.example.com.", "key-1", nil)); err != nil {
			t.Fatal(err)
		}
	}
	if fake.called(recordCreate) != 1 {
		t.Fatalf("created %d times, want once", fake.called(recordCreate))
	}
}

func TestTwoValuesOnOneNameLiveTogether(t *testing.T) {
	fake, server := start(t, zone{ID: zoneA, Name: "example.com"})
	s := solver(t)
	for _, key := range []string{"key-1", "key-2"} {
		if err := s.Present(request(t, server, "_acme-challenge.example.com.", key, nil)); err != nil {
			t.Fatal(err)
		}
	}
	got := fake.values(zoneA, "_acme-challenge")
	if len(got) != 2 || got[0] != `"key-1"` || got[1] != `"key-2"` {
		t.Fatalf("values = %v", got)
	}
}

func TestCleanUpDeletesOnlyItsValue(t *testing.T) {
	fake, server := start(t, zone{ID: zoneA, Name: "example.com"})
	fake.add(zoneA, typeTXT, "_acme-challenge", `"other"`)
	fake.add(zoneA, typeTXT, "_acme-challenge.www", `"key-1"`)
	fake.add(zoneA, typeTXT, "_acme-challenge", `"key-1"`)
	fake.add(zoneA, "CNAME", "_acme-challenge", `"key-1"`)
	if err := solver(t).CleanUp(request(t, server, "_acme-challenge.example.com.", "key-1", nil)); err != nil {
		t.Fatal(err)
	}
	if got := fake.values(zoneA, "_acme-challenge"); len(got) != 1 || got[0] != `"other"` {
		t.Fatalf("values = %v", got)
	}
	if len(fake.rows()) != 3 {
		t.Fatalf("records = %+v", fake.rows())
	}
}

func TestCleanUpOfAMissingRecordSucceeds(t *testing.T) {
	fake, server := start(t, zone{ID: zoneA, Name: "example.com"})
	s := solver(t)
	if err := s.CleanUp(request(t, server, "_acme-challenge.example.com.", "key-1", nil)); err != nil {
		t.Fatal(err)
	}
	if err := s.CleanUp(request(t, server, "_acme-challenge.example.org.", "key-1", nil)); err != nil {
		t.Fatal(err)
	}
	if fake.called(recordDelete) != 0 {
		t.Fatal("delete was called without a matching record")
	}
}

func TestTheSecondPageIsRead(t *testing.T) {
	fake, server := start(t, zone{ID: zoneA, Name: "example.com"})
	fake.with(func() { fake.cap = 2 })
	fake.add(zoneA, typeTXT, "a", `"x"`)
	fake.add(zoneA, typeTXT, "b", `"x"`)
	ours := fake.add(zoneA, typeTXT, "_acme-challenge", `"key-1"`)
	s := solver(t)
	if err := s.Present(request(t, server, "_acme-challenge.example.com.", "key-1", nil)); err != nil {
		t.Fatal(err)
	}
	if fake.called(recordCreate) != 0 {
		t.Fatal("a record on the second page was not seen")
	}
	if err := s.CleanUp(request(t, server, "_acme-challenge.example.com.", "key-1", nil)); err != nil {
		t.Fatal(err)
	}
	for _, row := range fake.rows() {
		if row.ID == ours {
			t.Fatal("the record on the second page was not deleted")
		}
	}
}

func TestARowOfAnotherZoneIsIgnored(t *testing.T) {
	fake, server := start(t, zone{ID: zoneA, Name: "example.com"})
	foreign := fake.add(zoneB, typeTXT, "_acme-challenge", `"key-1"`)
	s := solver(t)
	if err := s.Present(request(t, server, "_acme-challenge.example.com.", "key-1", nil)); err != nil {
		t.Fatal(err)
	}
	if fake.called(recordCreate) != 1 {
		t.Fatal("a row of another zone was taken for the record")
	}
	if err := s.CleanUp(request(t, server, "_acme-challenge.example.com.", "key-1", nil)); err != nil {
		t.Fatal(err)
	}
	if rows := fake.rows(); len(rows) != 1 || rows[0].ID != foreign {
		t.Fatalf("records = %+v, want only the foreign row", rows)
	}
}

func TestARedirectIsNotFollowed(t *testing.T) {
	var mu sync.Mutex
	leaked := ""
	target := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		mu.Lock()
		defer mu.Unlock()
		leaked = r.Header.Get("Authorization") + "|hit"
	}))
	t.Cleanup(target.Close)
	source := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		http.Redirect(w, r, target.URL+r.URL.Path, http.StatusTemporaryRedirect)
	}))
	t.Cleanup(source.Close)
	err := solver(t).Present(request(t, source, "_acme-challenge.example.com.", "key-1", nil))
	if err == nil || !strings.Contains(err.Error(), "redirect") {
		t.Fatalf("err = %v, want a refused redirect", err)
	}
	mu.Lock()
	defer mu.Unlock()
	if leaked != "" {
		t.Fatalf("the redirect target was reached: %q", leaked)
	}
}

func TestPlainHTTPIsRefused(t *testing.T) {
	fake, server := start(t)
	plain := request(t, server, "_acme-challenge.example.com.", "key-1", map[string]any{
		"url": strings.Replace(server.URL, "https://", "http://", 1),
	})
	if err := solver(t).Present(plain); err == nil || !strings.Contains(err.Error(), "https") {
		t.Fatalf("err = %v, want https required", err)
	}
	if fake.called(zoneList)+fake.called(recordList)+fake.called(recordCreate) != 0 {
		t.Fatal("a request was sent")
	}
}

func TestAnErrorDoesNotCarryTheToken(t *testing.T) {
	fake, server := start(t, zone{ID: zoneA, Name: "example.com"})
	fake.with(func() { fake.failWith = "forbidden" })
	err := solver(t).Present(request(t, server, "_acme-challenge.example.com.", "key-1", nil))
	if err == nil {
		t.Fatal("want an error")
	}
	for _, part := range []string{`"forbidden"`, `"keel.error.forbidden"`, `"req-test"`, "403"} {
		if !strings.Contains(err.Error(), part) {
			t.Fatalf("err = %v, want %s", err, part)
		}
	}
	if strings.Contains(err.Error(), testToken) || strings.Contains(err.Error(), "SECRET") {
		t.Fatalf("err carries the token: %v", err)
	}
}

func TestACertificateOutsideTheBundleIsRefused(t *testing.T) {
	fake, server := start(t, zone{ID: zoneA, Name: "example.com"})
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	template := &x509.Certificate{
		SerialNumber:          big.NewInt(1),
		Subject:               pkix.Name{CommonName: "other"},
		NotBefore:             time.Now().Add(-time.Hour),
		NotAfter:              time.Now().Add(time.Hour),
		IsCA:                  true,
		BasicConstraintsValid: true,
		KeyUsage:              x509.KeyUsageCertSign,
	}
	der, err := x509.CreateCertificate(rand.Reader, template, template, &key.PublicKey, key)
	if err != nil {
		t.Fatal(err)
	}
	s := solver(t)
	for _, extra := range []map[string]any{{"caBundle": pemOf(der)}, {"caBundle": ""}} {
		err := s.Present(request(t, server, "_acme-challenge.example.com.", "key-1", extra))
		if err == nil || !strings.Contains(err.Error(), "certificate") {
			t.Fatalf("err = %v, want a certificate failure", err)
		}
	}
	if fake.called(zoneList)+fake.called(recordList)+fake.called(recordCreate) != 0 {
		t.Fatal("a request reached the server")
	}
}

func TestTheConfigIsChecked(t *testing.T) {
	_, server := start(t)
	for name, extra := range map[string]map[string]any{
		"unknown field": {"insecureSkipVerify": true},
		"ttl too low":   {"ttl": 30},
		"no secret ref": {"tokenSecretRef": map[string]string{"name": "keel-token"}},
	} {
		if err := solver(t).Present(request(t, server, "_acme-challenge.example.com.", "key-1", extra)); err == nil {
			t.Fatalf("%s: want an error", name)
		}
	}
}

func TestCleanUpDeletesWhatIsLeftAfterAParallelDelete(t *testing.T) {
	fake, server := start(t, zone{ID: zoneA, Name: "example.com"})
	first := fake.add(zoneA, typeTXT, "_acme-challenge", `"key-1"`)
	fake.add(zoneA, typeTXT, "_acme-challenge", `"key-1"`)
	other := fake.add(zoneA, typeTXT, "_acme-challenge", `"other"`)
	foreign := fake.add(zoneB, typeTXT, "_acme-challenge", `"key-1"`)
	fake.with(func() {
		fake.vanish = func(f *fakeKeel) {
			var kept []record
			for _, row := range f.records {
				if row.ID != first {
					kept = append(kept, row)
				}
			}
			f.records = kept
		}
	})
	if err := solver(t).CleanUp(request(t, server, "_acme-challenge.example.com.", "key-1", nil)); err != nil {
		t.Fatal(err)
	}
	rows := fake.rows()
	if len(rows) != 2 || rows[0].ID != other || rows[1].ID != foreign {
		t.Fatalf("records = %+v, want only the other value and the foreign row", rows)
	}
	if fake.called(recordDelete) != 2 {
		t.Fatalf("delete called %d times, want 2", fake.called(recordDelete))
	}
}

func TestAnAnswerAboveTheLimitIsRefused(t *testing.T) {
	fake, server := start(t, zone{ID: zoneA, Name: "example.com"})
	fake.with(func() { fake.huge = true })
	err := solver(t).Present(request(t, server, "_acme-challenge.example.com.", "key-1", nil))
	if err == nil || !strings.Contains(err.Error(), "exceeds") {
		t.Fatalf("err = %v, want an answer over the limit", err)
	}
}

func TestParallelPresentsOnOneNameKeepEveryValue(t *testing.T) {
	fake, server := start(t, zone{ID: zoneA, Name: "example.com"})
	s := solver(t)
	const count = 8
	errs := make(chan error, count)
	var wg sync.WaitGroup
	for i := range count {
		challenge := request(t, server, "_acme-challenge.example.com.", fmt.Sprintf("key-%d", i), nil)
		wg.Add(1)
		go func() {
			defer wg.Done()
			errs <- s.Present(challenge)
		}()
	}
	wg.Wait()
	close(errs)
	for err := range errs {
		if err != nil {
			t.Fatal(err)
		}
	}
	got := map[string]int{}
	for _, value := range fake.values(zoneA, "_acme-challenge") {
		got[value]++
	}
	for i := range count {
		if got[fmt.Sprintf(`"key-%d"`, i)] != 1 {
			t.Fatalf("values = %v, want each key once", got)
		}
	}
	if len(got) != count {
		t.Fatalf("values = %v", got)
	}
}
