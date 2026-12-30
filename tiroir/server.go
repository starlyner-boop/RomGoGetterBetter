package main

import (
	"context"
	"crypto/rand"
	"embed"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"sync"
	"time"
)

//go:embed web
var webFiles embed.FS

type Scan struct {
	entries []Entry
}

type Server struct {
	store   *Store
	fetch   *Fetcher
	manager *Manager
	token   string
	host    string

	mu       sync.Mutex
	scans    map[int]*Scan
	nextScan int
	reading  [2]int // sources lues, total
	clients  int
	lastSeen time.Time
}

func newServer(store *Store) *Server {
	b := make([]byte, 16)
	rand.Read(b)
	s := &Server{store: store, token: hex.EncodeToString(b), scans: map[int]*Scan{}, lastSeen: time.Now()}
	s.fetch = newFetcher(store.auth)
	s.manager = newManager(s.fetch)
	v := store.settings()
	s.manager.configure(v.Parallel, v.CheckMD5)
	return s
}

type handler func(r *http.Request) (any, error)

func (s *Server) routes() http.Handler {
	mux := http.NewServeMux()
	mux.HandleFunc("GET /{$}", func(w http.ResponseWriter, r *http.Request) {
		page, _ := webFiles.ReadFile("web/index.html")
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		w.Header().Set("Content-Security-Policy", "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'")
		fmt.Fprint(w, strings.Replace(string(page), "{{token}}", s.token, 1))
	})
	mux.HandleFunc("GET /ping", func(w http.ResponseWriter, r *http.Request) { fmt.Fprint(w, "tiroir") })
	mux.Handle("GET /web/", http.FileServerFS(webFiles))
	mux.HandleFunc("GET /api/events", s.events)
	api := map[string]handler{
		"GET /api/state":        s.getState,
		"PUT /api/settings":     s.putSettings,
		"POST /api/group":       s.postGroup,
		"POST /api/groupdelete": s.postGroupDelete,
		"POST /api/scan":        s.postScan,
		"POST /api/best":        s.postBest,
		"POST /api/dat":         s.postDat,
		"POST /api/present":     s.postPresent,
		"POST /api/download":    s.postDownload,
		"POST /api/queue":       s.postQueue,
		"GET /api/browse":       s.getBrowse,
		"POST /api/mkdir":       s.postMkdir,
		"POST /api/open":        s.postOpen,
	}
	for route, h := range api {
		mux.HandleFunc(route, func(w http.ResponseWriter, r *http.Request) {
			v, err := h(r)
			w.Header().Set("Content-Type", "application/json")
			if err != nil {
				w.WriteHeader(400)
				v = map[string]string{"error": err.Error()}
			}
			json.NewEncoder(w).Encode(v)
		})
	}
	// Seule la page servie par Tiroir peut parler à Tiroir.
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Host != s.host {
			http.Error(w, "hôte refusé", 403)
			return
		}
		if strings.HasPrefix(r.URL.Path, "/api/") {
			t := r.Header.Get("X-Token")
			if r.URL.Path == "/api/events" {
				t = r.URL.Query().Get("token")
			}
			if t != s.token {
				http.Error(w, "jeton refusé", 403)
				return
			}
		}
		w.Header().Set("Cache-Control", "no-store")
		w.Header().Set("X-Content-Type-Options", "nosniff")
		mux.ServeHTTP(w, r)
	})
}

func decode[T any](r *http.Request) (T, error) {
	var v T
	if err := json.NewDecoder(r.Body).Decode(&v); err != nil {
		return v, errors.New("demande invalide")
	}
	return v, nil
}

func (s *Server) publicSettings() map[string]any {
	v := s.store.settings()
	return map[string]any{"dest": v.Dest, "destOK": isDir(v.Dest), "lang": v.Lang, "strict": v.Strict, "parallel": v.Parallel,
		"checkMD5": v.CheckMD5, "recursive": v.Recursive, "group": v.Group, "hasKeys": v.Access != "" && v.Secret != "", "free": freeSpace(v.Dest)}
}

func isDir(p string) bool {
	i, err := os.Stat(p)
	return p != "" && err == nil && i.IsDir()
}

func (s *Server) getState(r *http.Request) (any, error) {
	s.store.mu.Lock()
	groups, dats := s.store.Groups, s.store.Dats
	s.store.mu.Unlock()
	return map[string]any{"groups": groups, "dats": dats, "settings": s.publicSettings(), "dataDir": s.store.dir}, nil
}

// putSettings ne modifie que les champs envoyés.
func (s *Server) putSettings(r *http.Request) (any, error) {
	v := s.store.settings()
	before := v.Dest
	if err := json.NewDecoder(r.Body).Decode(&v); err != nil {
		return nil, errors.New("demande invalide")
	}
	if v.Dest != before && !filepath.IsAbs(v.Dest) {
		return nil, errors.New("indiquez un chemin complet, par exemple C:\\Jeux")
	}
	if err := s.store.saveSettings(v); err != nil {
		return nil, err
	}
	v = s.store.settings()
	s.manager.configure(v.Parallel, v.CheckMD5)
	return s.publicSettings(), nil
}

type groupReq struct {
	Dat              bool
	Old, Name, Lines string
}

func (s *Server) postGroup(r *http.Request) (any, error) {
	q, err := decode[groupReq](r)
	if err != nil {
		return nil, err
	}
	if err := s.store.saveGroup(q.Dat, q.Old, q.Name, q.Lines); err != nil {
		return nil, err
	}
	return s.getState(r)
}

func (s *Server) postGroupDelete(r *http.Request) (any, error) {
	q, err := decode[groupReq](r)
	if err != nil {
		return nil, err
	}
	if err := s.store.deleteGroup(q.Dat, q.Name); err != nil {
		return nil, err
	}
	return s.getState(r)
}

func (s *Server) postScan(r *http.Request) (any, error) {
	q, err := decode[struct{ Lines string }](r)
	if err != nil {
		return nil, err
	}
	lines := splitLines(q.Lines)
	if len(lines) == 0 {
		return nil, errors.New("ce groupe ne contient aucune source")
	}
	entries, results := s.fetch.scan(r.Context(), lines, s.store.settings().Recursive, func(done, total int) {
		s.mu.Lock()
		s.reading = [2]int{done, total}
		s.mu.Unlock()
	})
	s.mu.Lock()
	defer s.mu.Unlock()
	s.reading = [2]int{}
	if r.Context().Err() != nil {
		return nil, errors.New("lecture annulée")
	}
	s.nextScan++
	s.scans[s.nextScan] = &Scan{entries}
	delete(s.scans, s.nextScan-12)
	return map[string]any{"scan": s.nextScan, "entries": entries, "sources": results}, nil
}

func (s *Server) scan(id int) (*Scan, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if sc := s.scans[id]; sc != nil {
		return sc, nil
	}
	return nil, errors.New("liste expirée, relisez les sources")
}

type scanReq struct {
	Scan int
	IDs  []int
	Dat  string
}

func (s *Server) withScan(r *http.Request) (scanReq, *Scan, error) {
	q, err := decode[scanReq](r)
	if err != nil {
		return q, nil, err
	}
	sc, err := s.scan(q.Scan)
	return q, sc, err
}

func (s *Server) postBest(r *http.Request) (any, error) {
	_, sc, err := s.withScan(r)
	if err != nil {
		return nil, err
	}
	v := s.store.settings()
	return pickBest(sc.entries, v.Lang, v.Strict), nil
}

func (s *Server) postDat(r *http.Request) (any, error) {
	q, sc, err := s.withScan(r)
	if err != nil {
		return nil, err
	}
	s.store.mu.Lock()
	lines := s.store.Dats[q.Dat]
	s.store.mu.Unlock()
	names, err := s.fetch.datNames(r.Context(), splitLines(lines))
	if err != nil {
		return nil, err
	}
	return matchDat(sc.entries, names), nil
}

// postPresent rend les fichiers déjà dans la destination avec la bonne taille.
func (s *Server) postPresent(r *http.Request) (any, error) {
	_, sc, err := s.withScan(r)
	if err != nil {
		return nil, err
	}
	sizes := map[string]int64{}
	files, _ := os.ReadDir(s.store.settings().Dest)
	for _, f := range files {
		if i, err := f.Info(); err == nil && i.Mode().IsRegular() {
			sizes[strings.ToLower(f.Name())] = i.Size()
		}
	}
	out := []int{}
	for _, e := range sc.entries {
		if n, ok := sizes[strings.ToLower(safeName(e.Name))]; ok && (e.Size == 0 || n == e.Size) {
			out = append(out, e.ID)
		}
	}
	return out, nil
}

func (s *Server) postDownload(r *http.Request) (any, error) {
	q, sc, err := s.withScan(r)
	if err != nil {
		return nil, err
	}
	dest := s.store.settings().Dest
	if dest == "" {
		return nil, errors.New("choisissez d'abord un dossier de destination")
	}
	if err := os.MkdirAll(dest, 0o755); err != nil {
		return nil, errors.New("dossier de destination inaccessible : " + dest)
	}
	var list []Entry
	for _, id := range q.IDs {
		if id >= 0 && id < len(sc.entries) {
			list = append(list, sc.entries[id])
		}
	}
	if len(list) == 0 {
		return nil, errors.New("aucun jeu coché")
	}
	return map[string]int{"added": s.manager.add(list, dest)}, nil
}

func (s *Server) postQueue(r *http.Request) (any, error) {
	q, err := decode[struct{ Action string }](r)
	if err != nil {
		return nil, err
	}
	switch q.Action {
	case "pause":
		s.manager.pause()
	case "resume":
		s.manager.resume()
	case "cancel":
		s.manager.cancel()
	case "clear":
		s.manager.clear()
	case "retry":
		s.manager.retry()
	default:
		return nil, errors.New("action inconnue")
	}
	return s.manager.snapshot(), nil
}

func (s *Server) getBrowse(r *http.Request) (any, error) {
	p := r.URL.Query().Get("path")
	if p == "" {
		p, _ = os.UserHomeDir()
	}
	if p == "/drives" {
		return map[string]any{"path": "", "parent": "", "dirs": drives()}, nil
	}
	p = filepath.Clean(p)
	items, err := os.ReadDir(p)
	if err != nil {
		return nil, errors.New("dossier inaccessible : " + p)
	}
	dirs := []string{}
	for _, d := range items {
		if d.IsDir() && !strings.HasPrefix(d.Name(), ".") && !strings.HasPrefix(d.Name(), "$") {
			dirs = append(dirs, filepath.Join(p, d.Name()))
		}
	}
	sort.Slice(dirs, func(i, j int) bool { return strings.ToLower(dirs[i]) < strings.ToLower(dirs[j]) })
	parent := filepath.Dir(p)
	if parent == p {
		parent = "/drives"
	}
	return map[string]any{"path": p, "parent": parent, "dirs": dirs}, nil
}

func (s *Server) postMkdir(r *http.Request) (any, error) {
	q, err := decode[struct{ Path, Name string }](r)
	if err != nil {
		return nil, err
	}
	if strings.TrimSpace(q.Name) == "" || !filepath.IsAbs(q.Path) {
		return nil, errors.New("donnez un nom au dossier")
	}
	p := filepath.Join(q.Path, safeName(strings.TrimSpace(q.Name)))
	if err := os.Mkdir(p, 0o755); err != nil {
		return nil, errors.New("impossible de créer ce dossier")
	}
	return map[string]string{"path": p}, nil
}

func (s *Server) postOpen(r *http.Request) (any, error) {
	dest := s.store.settings().Dest
	if !isDir(dest) {
		return nil, errors.New("ce dossier n'existe pas encore")
	}
	return true, openPath(dest)
}

// events pousse l'état des téléchargements et de la lecture en cours.
func (s *Server) events(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Content-Type", "text/event-stream")
	s.mu.Lock()
	s.clients++
	s.mu.Unlock()
	defer func() {
		s.mu.Lock()
		s.clients--
		s.lastSeen = time.Now()
		s.mu.Unlock()
	}()
	tick := time.NewTicker(400 * time.Millisecond)
	defer tick.Stop()
	last, sent := "", time.Now()
	for {
		s.mu.Lock()
		reading := s.reading
		s.mu.Unlock()
		b, _ := json.Marshal(map[string]any{"queue": s.manager.snapshot(), "reading": reading})
		if string(b) != last || time.Since(sent) > 10*time.Second {
			last, sent = string(b), time.Now()
			if _, err := fmt.Fprintf(w, "data: %s\n\n", b); err != nil {
				return
			}
			w.(http.Flusher).Flush()
		}
		select {
		case <-r.Context().Done():
			return
		case <-tick.C:
		}
	}
}

// waitIdle rend la main quand la fenêtre est fermée et la file terminée.
func (s *Server) waitIdle(ctx context.Context, grace time.Duration) {
	for ctx.Err() == nil {
		time.Sleep(time.Second)
		s.mu.Lock()
		idle := s.clients == 0 && time.Since(s.lastSeen) > grace
		s.mu.Unlock()
		if idle && !s.manager.busy() {
			return
		}
	}
}
