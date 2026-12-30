package main

import (
	"bytes"
	"context"
	"crypto/md5"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

func TestParseName(t *testing.T) {
	e := parseName("Blue Comet (Europe) (En,Fr,De) (Disc 2) (Rev 1).zip")
	if e.Title != "Blue Comet" || !reflect.DeepEqual(e.Langs, []string{"En", "Fr", "De"}) ||
		!reflect.DeepEqual(e.Regions, []string{"Europe"}) || e.disc != "2" || compareInts(e.version, []int{1, 1}) != 0 {
		t.Fatalf("%+v", e)
	}
	for name, unwanted := range map[string]bool{
		"A (USA) (Beta 2).zip": true, "A (Japan) (Kiosk Demo).zip": true, "[BIOS] Console (World).zip": true,
		"Demolition Day (USA).zip": false, "A (USA) (Program).zip": true, "A (USA).zip": false,
	} {
		if parseName(name).Unwanted != unwanted {
			t.Errorf("%s : attendu %v", name, unwanted)
		}
	}
	if e := parseName("Mr. Robot 2.5 (USA)"); e.Title != "Mr. Robot 2.5" {
		t.Errorf("titre %q", e.Title)
	}
}

func best(lang string, strict bool, names ...string) string {
	var list []Entry
	for i, n := range names {
		e := parseName(n)
		e.ID = i
		list = append(list, e)
	}
	var out []string
	for _, id := range pickBest(list, lang, strict) {
		out = append(out, names[id])
	}
	return strings.Join(out, " | ")
}

func TestPickBest(t *testing.T) {
	for _, c := range []struct {
		lang   string
		strict bool
		in     []string
		want   string
	}{
		{"Fr", false, []string{"A (USA).zip", "A (Europe) (En,Fr).zip", "A (Japan).zip"}, "A (Europe) (En,Fr).zip"},
		{"Fr", false, []string{"A (France).zip", "A (Europe) (En,Fr).zip"}, "A (France).zip"},
		{"En", false, []string{"A (France).zip", "A (USA).zip", "A (USA) (Rev 2).zip", "A (USA) (Rev 10).zip"}, "A (USA) (Rev 10).zip"},
		{"Fr", false, []string{"A (USA) (Beta).zip"}, ""},
		{"Fr", false, []string{"A (Japan).zip"}, "A (Japan).zip"},
		{"Fr", true, []string{"A (Japan).zip"}, ""},
		{"Fr", false, []string{"A (USA) (Disc 1).zip", "A (USA) (Disc 1) (Rev 1).zip", "A (USA) (Disc 2).zip", "A (Japan) (Disc 1).zip"},
			"A (USA) (Disc 1) (Rev 1).zip | A (USA) (Disc 2).zip"},
		{"Fr", false, []string{"A (USA) (Track 1).bin", "A (USA) (Track 2).bin", "A (USA).cue"}, "A (USA) (Track 1).bin | A (USA) (Track 2).bin | A (USA).cue"},
		{"Fr", false, []string{"A (USA).7z", "A (USA).zip"}, "A (USA).7z"},
		{"Fr", false, []string{"A (Japan) [T-Fr by X].zip", "A (Japan).zip"}, "A (Japan) [T-Fr by X].zip"},
	} {
		if got := best(c.lang, c.strict, c.in...); got != c.want {
			t.Errorf("%v\n  obtenu  %q\n  attendu %q", c.in, got, c.want)
		}
	}
}

var data = bytes.Repeat([]byte("0123456789abcdef"), 40000)

func sum(b []byte) string { h := md5.Sum(b); return hex.EncodeToString(h[:]) }

type rig struct {
	*Manager
	dir  string
	url  string
	hits atomic.Int32
}

func newRig(t *testing.T, h func(n int32, w http.ResponseWriter, r *http.Request)) *rig {
	g := &rig{dir: t.TempDir()}
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { h(g.hits.Add(1), w, r) }))
	t.Cleanup(srv.Close)
	g.url = srv.URL
	g.Manager = newManager(newFetcher(func() string { return "" }))
	g.backoff, g.stall = time.Millisecond, 300*time.Millisecond
	return g
}

func (g *rig) entry(name string) Entry {
	return Entry{Name: name, Size: int64(len(data)), md5: sum(data), url: g.url + "/" + name}
}

func (g *rig) wait(t *testing.T) Snapshot {
	t.Helper()
	for i := 0; i < 500; i++ {
		if !g.busy() {
			return g.snapshot()
		}
		time.Sleep(10 * time.Millisecond)
	}
	t.Fatal("file bloquée")
	return Snapshot{}
}

func (g *rig) check(t *testing.T, name string) {
	t.Helper()
	b, err := os.ReadFile(filepath.Join(g.dir, name))
	if err != nil || !bytes.Equal(b, data) {
		t.Fatalf("contenu incorrect : %v", err)
	}
	if _, err := os.Stat(filepath.Join(g.dir, name+".part")); err == nil {
		t.Fatal(".part oublié")
	}
}

func serve(w http.ResponseWriter, r *http.Request) {
	http.ServeContent(w, r, "", time.Time{}, bytes.NewReader(data))
}

func TestDownloadAndSkip(t *testing.T) {
	g := newRig(t, func(_ int32, w http.ResponseWriter, r *http.Request) { serve(w, r) })
	g.add([]Entry{g.entry("a.zip"), g.entry("b.zip"), g.entry("a.zip")}, g.dir)
	if s := g.wait(t); s.Done != 2 || s.Bytes != s.Size {
		t.Fatalf("%+v", s)
	}
	g.check(t, "a.zip")
	g.add([]Entry{g.entry("a.zip")}, g.dir)
	if s := g.wait(t); s.Skipped != 1 || s.Total != 1 || g.hits.Load() != 2 {
		t.Fatalf("%+v", s)
	}
}

func TestResumeAfterCut(t *testing.T) {
	var ranges atomic.Value
	g := newRig(t, func(n int32, w http.ResponseWriter, r *http.Request) {
		if n == 1 {
			w.Header().Set("Content-Length", fmt.Sprint(len(data)))
			w.Write(data[:100000])
			return // coupure
		}
		ranges.Store(r.Header.Get("Range"))
		serve(w, r)
	})
	g.add([]Entry{g.entry("a.zip")}, g.dir)
	if s := g.wait(t); s.Done != 1 {
		t.Fatalf("%+v", s)
	}
	if r, _ := ranges.Load().(string); !strings.HasPrefix(r, "bytes=") || r == "bytes=0-" {
		t.Fatalf("pas de reprise : %q", r)
	}
	g.check(t, "a.zip")
}

func TestStallThenOK(t *testing.T) {
	g := newRig(t, func(n int32, w http.ResponseWriter, r *http.Request) {
		if n == 1 {
			w.Header().Set("Content-Length", fmt.Sprint(len(data)))
			w.Write(data[:1000])
			w.(http.Flusher).Flush()
			<-r.Context().Done()
			return
		}
		serve(w, r)
	})
	g.add([]Entry{g.entry("a.zip")}, g.dir)
	if s := g.wait(t); s.Done != 1 {
		t.Fatalf("%+v", s)
	}
	g.check(t, "a.zip")
}

func TestCorruptKeepsOldFile(t *testing.T) {
	bad := bytes.Repeat([]byte("x"), len(data))
	g := newRig(t, func(_ int32, w http.ResponseWriter, r *http.Request) { w.Write(bad) })
	old := filepath.Join(g.dir, "a.zip")
	os.WriteFile(old, []byte("ancien"), 0o644)
	g.add([]Entry{g.entry("a.zip")}, g.dir)
	s := g.wait(t)
	if len(s.Failed) != 1 || !strings.Contains(s.Failed[0].Note, "abîmé") {
		t.Fatalf("%+v", s)
	}
	if b, _ := os.ReadFile(old); string(b) != "ancien" {
		t.Fatal("ancien fichier perdu")
	}
}

func TestForbiddenFailsOnceThenRetry(t *testing.T) {
	g := newRig(t, func(n int32, w http.ResponseWriter, r *http.Request) {
		if n == 1 {
			w.WriteHeader(403)
			return
		}
		serve(w, r)
	})
	g.add([]Entry{g.entry("a.zip")}, g.dir)
	if s := g.wait(t); len(s.Failed) != 1 || g.hits.Load() != 1 {
		t.Fatalf("%+v", s)
	}
	g.retry()
	if s := g.wait(t); s.Done != 1 {
		t.Fatalf("%+v", s)
	}
}

func TestPauseResumeCancel(t *testing.T) {
	g := newRig(t, func(n int32, w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Range") == "" {
			w.Header().Set("Content-Length", fmt.Sprint(len(data)))
			w.Write(data[:300000])
			w.(http.Flusher).Flush()
			<-r.Context().Done()
			return
		}
		serve(w, r)
	})
	g.stall = time.Minute
	g.add([]Entry{g.entry("a.zip")}, g.dir)
	for g.snapshot().Bytes < 200000 {
		time.Sleep(5 * time.Millisecond)
	}
	g.pause()
	if s := g.wait(t); !s.Paused || s.Queued != 1 {
		for g.snapshot().Queued != 1 {
			time.Sleep(5 * time.Millisecond)
		}
	}
	g.resume()
	if s := g.wait(t); s.Done != 1 {
		t.Fatalf("%+v", s)
	}
	g.check(t, "a.zip")
	g.pause()
	g.jobs = append(g.jobs, &Job{Status: stQueued})
	g.cancel()
	if s := g.snapshot(); s.Queued != 0 || s.Paused || s.Done != 1 {
		t.Fatalf("%+v", s)
	}
}

func TestSafeNameAndCollision(t *testing.T) {
	for in, want := range map[string]string{`../../x.zip`: ".._.._x.zip", "a:b?.zip": "a_b_.zip", "con.zip": "_con.zip", "a. ": "a", "": "_"} {
		if got := safeName(in); got != want {
			t.Errorf("%q → %q, attendu %q", in, got, want)
		}
	}
}

func TestSources(t *testing.T) {
	mux := http.NewServeMux()
	mux.HandleFunc("/metadata/jeux", func(w http.ResponseWriter, r *http.Request) {
		fmt.Fprint(w, `{"files":[{"name":"sous/Tiny Rover (USA).zip","source":"original","size":"12","md5":"AB"},
			{"name":"Paper Lantern (Europe).zip","source":"original","size":"5"},{"name":"x_meta.xml","source":"original"},
			{"name":"d.zip","source":"derivative"}]}`)
	})
	mux.HandleFunc("/metadata/vide", func(w http.ResponseWriter, r *http.Request) { fmt.Fprint(w, `{}`) })
	mux.HandleFunc("/nas/", func(w http.ResponseWriter, r *http.Request) {
		fmt.Fprint(w, `<title>Index of /nas</title><a href="../">../</a><a href="?C=N">N</a>
<a href="Blue%20Comet%20%28USA%29.zip">Blue Comet..&gt;</a>   01-Jan-2026 10:00    640000
<a href="sous/">sous/</a><a href="http://ailleurs.test/x.zip">x</a>`)
	})
	srv := httptest.NewServer(mux)
	defer srv.Close()
	f := newFetcher(func() string { return "" })
	f.ia = srv.URL
	ctx := context.Background()

	list, err := f.read(ctx, "https://archive.org/details/jeux", false)
	if err != nil || len(list) != 2 || list[0].Name != "Tiny Rover (USA).zip" || list[0].md5 != "ab" ||
		!strings.HasSuffix(list[0].url, "/download/jeux/sous/Tiny%20Rover%20%28USA%29.zip") {
		t.Fatalf("%v %+v", err, list)
	}
	if list, _ := f.read(ctx, "https://archive.org/download/jeux/sous/", false); len(list) != 1 {
		t.Fatalf("sous-dossier : %+v", list)
	}
	if _, err := f.read(ctx, "https://archive.org/download/vide", false); err == nil {
		t.Fatal("collection vide acceptée")
	}
	if list, err := f.read(ctx, srv.URL+"/nas", false); err != nil || len(list) != 1 || list[0].Size != 640000 {
		t.Fatalf("%v %+v", err, list)
	}
	dir := t.TempDir()
	os.WriteFile(filepath.Join(dir, "Blue Comet (USA).zip"), []byte("abc"), 0o644)
	os.Mkdir(filepath.Join(dir, "d"), 0o755)
	os.WriteFile(filepath.Join(dir, "d", "Z (USA).zip"), nil, 0o644)
	all, res := f.scan(ctx, []string{srv.URL + "/nas/", dir, "https://archive.org/download/vide"}, false, func(int, int) {})
	if len(all) != 1 || !all[0].Local || res[2].Error == "" {
		t.Fatalf("%+v %+v", all, res)
	}
	if l, _ := readFolder(dir, true); len(l) != 2 {
		t.Fatal("sous-dossiers non lus")
	}
}

func TestDat(t *testing.T) {
	p := filepath.Join(t.TempDir(), "a.dat")
	os.WriteFile(p, []byte(`<?xml version="1.0"?><!DOCTYPE datafile><datafile><game name="A (USA)"><rom name="A (USA).bin"/></game></datafile>`), 0o644)
	names, err := newFetcher(func() string { return "" }).datNames(context.Background(), []string{p})
	if err != nil {
		t.Fatal(err)
	}
	if got := matchDat([]Entry{{ID: 0, Name: "A (USA).zip"}, {ID: 1, Name: "B (USA).zip"}}, names); !reflect.DeepEqual(got, []int{0}) {
		t.Fatal(got)
	}
}

func TestStoreImportsOldData(t *testing.T) {
	dir := t.TempDir()
	for _, n := range []string{groupsFile, datFile, oldSettings} {
		b, err := os.ReadFile(filepath.Join("..", n))
		if err != nil {
			t.Skip(err)
		}
		os.WriteFile(filepath.Join(dir, n), b, 0o644)
	}
	s, err := openStore(dir)
	if err != nil || len(s.Groups) != 19 || len(s.Dats) != 2 || s.Settings.Dest != `X:\Http\temp` || s.Settings.Parallel != 4 {
		t.Fatalf("%v %+v", err, s)
	}
	if s.saveGroup(false, "", "PS1 Archive", "x") == nil {
		t.Fatal("groupe écrasé")
	}
	if err := s.saveGroup(false, "", "Mes jeux", " C:\\Jeux \n\nC:\\Jeux"); err != nil {
		t.Fatal(err)
	}
	s, _ = openStore(dir)
	if s.Groups["Mes jeux"] != `C:\Jeux` || len(s.Groups) != 20 {
		t.Fatalf("%q", s.Groups["Mes jeux"])
	}
}

func TestServerGuards(t *testing.T) {
	st, _ := openStore(t.TempDir())
	s := newServer(st)
	srv := httptest.NewServer(s.routes())
	defer srv.Close()
	s.host = srv.Listener.Addr().String()
	call := func(token, host string) int {
		r, _ := http.NewRequest("GET", srv.URL+"/api/state", nil)
		r.Header.Set("X-Token", token)
		if host != "" {
			r.Host = host
		}
		res, err := http.DefaultClient.Do(r)
		if err != nil {
			t.Fatal(err)
		}
		defer res.Body.Close()
		json.NewDecoder(res.Body).Decode(&map[string]any{})
		return res.StatusCode
	}
	if a, b, c := call(s.token, ""), call("faux", ""), call(s.token, "evil.test"); a != 200 || b != 403 || c != 403 {
		t.Fatal(a, b, c)
	}
}
