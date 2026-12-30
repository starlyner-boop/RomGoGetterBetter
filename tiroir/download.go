package main

import (
	"context"
	"crypto/md5"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"sync"
	"time"
)

const (
	stQueued  = "queued"
	stActive  = "active"
	stDone    = "done"
	stSkipped = "skipped" // déjà présent et correct
	stFailed  = "failed"
)

type Job struct {
	ID     int    `json:"id"`
	Name   string `json:"name"`
	Size   int64  `json:"size"`
	Bytes  int64  `json:"bytes"`
	Status string `json:"status"`
	Note   string `json:"note,omitempty"`

	entry Entry
	dest  string
}

// Snapshot est l'état envoyé à l'interface.
type Snapshot struct {
	Active  []Job   `json:"active"`
	Failed  []Job   `json:"failed"`
	Recent  []Job   `json:"recent"`
	Queued  int     `json:"queued"`
	Done    int     `json:"done"`
	Skipped int     `json:"skipped"`
	Total   int     `json:"total"`
	Bytes   int64   `json:"bytes"`
	Size    int64   `json:"size"`
	Speed   float64 `json:"speed"`
	Paused  bool    `json:"paused"`
}

type Manager struct {
	mu       sync.Mutex
	fetch    *Fetcher
	jobs     []*Job
	cancels  map[*Job]context.CancelFunc
	nextID   int
	running  int
	parallel int
	checkMD5 bool
	paused   bool
	stall    time.Duration
	backoff  time.Duration
	speed    float64
	lastSum  int64 // octets transférés depuis le lancement
	sum      int64
	lastTick time.Time
}

func newManager(f *Fetcher) *Manager {
	return &Manager{fetch: f, cancels: map[*Job]context.CancelFunc{}, parallel: 3, checkMD5: true,
		stall: 60 * time.Second, backoff: 3 * time.Second, lastTick: time.Now()}
}

func (m *Manager) configure(parallel int, checkMD5 bool) {
	m.mu.Lock()
	m.parallel, m.checkMD5 = parallel, checkMD5
	m.schedule()
	m.mu.Unlock()
}

var badChars = regexp.MustCompile(`[<>:"/\\|?*\x00-\x1f]`)
var reserved = regexp.MustCompile(`(?i)^(con|prn|aux|nul|com[0-9]|lpt[0-9])(\.|$)`)

// safeName rend un nom de fichier valable sous Windows et sans chemin.
func safeName(name string) string {
	n := strings.TrimRight(badChars.ReplaceAllString(name, "_"), ". ")
	if n == "" || reserved.MatchString(n) {
		n = "_" + n
	}
	return n
}

// add met des fichiers en file et rend le nombre réellement ajouté.
func (m *Manager) add(entries []Entry, dir string) int {
	m.mu.Lock()
	defer m.mu.Unlock()
	// Un nouveau lot repart d'un compteur propre si le précédent est fini.
	if m.running == 0 && m.count(stQueued) == 0 {
		m.jobs = nil
	}
	pending := map[string]bool{}
	for _, j := range m.jobs {
		if j.Status == stQueued || j.Status == stActive {
			pending[strings.ToLower(j.dest)] = true
		}
	}
	added := 0
	for _, e := range entries {
		dest := filepath.Join(dir, safeName(e.Name))
		if pending[strings.ToLower(dest)] {
			continue
		}
		pending[strings.ToLower(dest)] = true
		m.nextID++
		m.jobs = append(m.jobs, &Job{ID: m.nextID, Name: e.Name, Size: e.Size, Status: stQueued, entry: e, dest: dest})
		added++
	}
	m.paused = false
	m.schedule()
	return added
}

func (m *Manager) count(status string) int {
	n := 0
	for _, j := range m.jobs {
		if j.Status == status {
			n++
		}
	}
	return n
}

func (m *Manager) busy() bool {
	m.mu.Lock()
	defer m.mu.Unlock()
	return m.running > 0 || (!m.paused && m.count(stQueued) > 0)
}

// schedule lance des téléchargements tant qu'il reste de la place. m.mu est tenu.
func (m *Manager) schedule() {
	for _, j := range m.jobs {
		if m.paused || m.running >= m.parallel {
			return
		}
		if j.Status != stQueued {
			continue
		}
		ctx, cancel := context.WithCancel(context.Background())
		m.cancels[j] = cancel
		j.Status, j.Note, j.Bytes = stActive, "", 0
		m.running++
		go m.run(ctx, j)
	}
}

func (m *Manager) run(ctx context.Context, j *Job) {
	status, err := m.process(ctx, j)
	m.mu.Lock()
	defer m.mu.Unlock()
	m.cancels[j]()
	delete(m.cancels, j)
	m.running--
	switch {
	case err == nil:
		j.Status, j.Note = status, ""
	case errors.Is(err, context.Canceled):
		j.Status = stQueued // pause : le fichier partiel est conservé
	default:
		j.Status, j.Note = stFailed, err.Error()
	}
	m.schedule()
}

func (m *Manager) pause() {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.paused = true
	for _, c := range m.cancels {
		c()
	}
}

func (m *Manager) resume() {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.paused = false
	m.schedule()
}

// cancel vide la file. Les fichiers partiels permettent de reprendre plus tard.
func (m *Manager) cancel() {
	m.mu.Lock()
	defer m.mu.Unlock()
	kept := m.jobs[:0:0]
	for _, j := range m.jobs {
		if j.Status != stQueued && j.Status != stActive {
			kept = append(kept, j)
		}
	}
	m.jobs = kept
	for _, c := range m.cancels {
		c()
	}
	m.paused = false
}

// clear oublie la liste une fois tout terminé.
func (m *Manager) clear() {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.running == 0 && m.count(stQueued) == 0 {
		m.jobs = nil
	}
}

func (m *Manager) retry() {
	m.mu.Lock()
	defer m.mu.Unlock()
	for _, j := range m.jobs {
		if j.Status == stFailed {
			j.Status, j.Note = stQueued, ""
		}
	}
	m.paused = false
	m.schedule()
}

func (m *Manager) snapshot() Snapshot {
	m.mu.Lock()
	defer m.mu.Unlock()
	now := time.Now()
	if dt := now.Sub(m.lastTick).Seconds(); dt >= 0.3 {
		inst := float64(m.sum-m.lastSum) / dt
		m.speed = m.speed*0.7 + inst*0.3
		if m.running == 0 {
			m.speed = 0
		}
		m.lastSum, m.lastTick = m.sum, now
	}
	s := Snapshot{Active: []Job{}, Failed: []Job{}, Recent: []Job{}, Speed: m.speed, Paused: m.paused, Total: len(m.jobs)}
	for _, j := range m.jobs {
		s.Size += j.Size
		switch j.Status {
		case stQueued:
			s.Queued++
		case stActive:
			s.Active = append(s.Active, *j)
			s.Bytes += j.Bytes
		case stFailed:
			s.Failed = append(s.Failed, *j)
			s.Bytes += j.Size
		default:
			if j.Status == stDone {
				s.Done++
			} else {
				s.Skipped++
			}
			s.Bytes += j.Size
			s.Recent = append(s.Recent, *j)
		}
	}
	if n := len(s.Recent); n > 30 {
		s.Recent = s.Recent[n-30:]
	}
	return s
}

func (m *Manager) progress(j *Job, n int64) {
	m.mu.Lock()
	j.Bytes += n
	m.sum += n
	m.mu.Unlock()
}

func (m *Manager) set(j *Job, f func()) {
	m.mu.Lock()
	f()
	m.mu.Unlock()
}

func fileMD5(ctx context.Context, p string) (string, error) {
	f, err := os.Open(p)
	if err != nil {
		return "", err
	}
	defer f.Close()
	h := md5.New()
	if _, err := io.Copy(h, ctxReader{ctx, f}); err != nil {
		return "", err
	}
	return hex.EncodeToString(h.Sum(nil)), nil
}

type ctxReader struct {
	ctx context.Context
	r   io.Reader
}

func (c ctxReader) Read(p []byte) (int, error) {
	if err := c.ctx.Err(); err != nil {
		return 0, err
	}
	return c.r.Read(p)
}

var errCorrupt = errors.New("fichier reçu abîmé (contrôle MD5 différent)")

// permanent marque une erreur qu'un nouvel essai ne corrigera pas.
type permanent struct{ error }

func (m *Manager) process(ctx context.Context, j *Job) (string, error) {
	m.mu.Lock()
	check := m.checkMD5
	m.mu.Unlock()
	want := ""
	if check {
		want = j.entry.md5
	}
	if err := os.MkdirAll(filepath.Dir(j.dest), 0o755); err != nil {
		return "", errors.New("impossible de créer le dossier de destination")
	}
	if ok, err := m.alreadyThere(ctx, j, want); err != nil {
		return "", err
	} else if ok {
		return stSkipped, nil
	}
	var err error
	for try := 0; try < 4; try++ {
		if try > 0 {
			note := fmt.Sprintf("nouvel essai (%d/3) : %v", try, err)
			m.set(j, func() { j.Note = note })
			select {
			case <-ctx.Done():
				return "", ctx.Err()
			case <-time.After(time.Duration(try) * m.backoff):
			}
		}
		if err = m.transfer(ctx, j, want); err == nil {
			return stDone, nil
		}
		if ctx.Err() != nil {
			return "", ctx.Err()
		}
		var p permanent
		if errors.As(err, &p) {
			return "", err
		}
	}
	return "", err
}

func (m *Manager) alreadyThere(ctx context.Context, j *Job, want string) (bool, error) {
	info, err := os.Stat(j.dest)
	if err != nil {
		return false, nil
	}
	if j.entry.path != "" {
		if src, err := os.Stat(j.entry.path); err == nil && os.SameFile(src, info) {
			return true, nil
		}
	}
	if j.Size > 0 && info.Size() != j.Size {
		return false, nil
	}
	if want == "" {
		return true, nil
	}
	m.set(j, func() { j.Note = "déjà présent, vérification" })
	sum, err := fileMD5(ctx, j.dest)
	if ctx.Err() != nil {
		return false, ctx.Err()
	}
	return err == nil && sum == want, nil
}

// transfer reçoit le fichier dans un .part, le contrôle, puis le met en place.
// Un fichier existant n'est remplacé qu'une fois le nouveau complet et correct.
func (m *Manager) transfer(ctx context.Context, j *Job, want string) error {
	part := j.dest + ".part"
	ctx, cancel := context.WithCancelCause(ctx)
	defer cancel(nil)

	h := md5.New()
	var offset int64
	if info, err := os.Stat(part); err == nil && j.entry.path == "" && (j.Size == 0 || info.Size() <= j.Size) {
		if f, err := os.Open(part); err == nil {
			offset, err = io.Copy(h, ctxReader{ctx, f})
			f.Close()
			if err != nil {
				return err
			}
		}
	}

	var body io.ReadCloser
	if j.entry.path != "" {
		f, err := os.Open(j.entry.path)
		if err != nil {
			return permanent{errors.New("fichier source introuvable")}
		}
		body = f
	} else if offset == 0 || offset != j.Size {
		req, err := m.fetch.request(ctx, j.entry.url)
		if err != nil {
			return permanent{err}
		}
		if offset > 0 {
			req.Header.Set("Range", fmt.Sprintf("bytes=%d-", offset))
		}
		res, err := m.fetch.client.Do(req)
		if err != nil {
			return netError(err)
		}
		body = res.Body
		switch {
		case res.StatusCode == 200:
			offset = 0 // le site ne sait pas reprendre : on recommence
			h.Reset()
			if j.Size == 0 && res.ContentLength > 0 {
				m.set(j, func() { j.Size = res.ContentLength })
			}
		case res.StatusCode == 206:
			if j.Size == 0 && res.ContentLength > 0 {
				m.set(j, func() { j.Size = offset + res.ContentLength })
			}
		case res.StatusCode == http.StatusRequestedRangeNotSatisfiable:
			body.Close()
			os.Remove(part)
			return errors.New("reprise impossible, téléchargement recommencé")
		case res.StatusCode == 429 || res.StatusCode >= 500:
			body.Close()
			return httpError(res.StatusCode)
		default:
			body.Close()
			return permanent{httpError(res.StatusCode)}
		}
	}
	m.set(j, func() { j.Bytes, j.Note = offset, "" })

	if body != nil {
		defer body.Close()
		flags := os.O_CREATE | os.O_WRONLY | os.O_APPEND
		if offset == 0 {
			flags = os.O_CREATE | os.O_WRONLY | os.O_TRUNC
		}
		out, err := os.OpenFile(part, flags, 0o644)
		if err != nil {
			return permanent{errors.New("écriture impossible dans le dossier de destination")}
		}
		watchdog := time.AfterFunc(m.stall, func() { cancel(errors.New("le téléchargement n'avançait plus")) })
		defer watchdog.Stop()
		buf := make([]byte, 256<<10)
		src := ctxReader{ctx, body}
		for {
			n, rerr := src.Read(buf)
			if n > 0 {
				watchdog.Reset(m.stall)
				if _, werr := out.Write(buf[:n]); werr != nil {
					out.Close()
					return permanent{errors.New("écriture impossible (disque plein ?)")}
				}
				h.Write(buf[:n])
				m.progress(j, int64(n))
			}
			if rerr == io.EOF {
				break
			}
			if rerr != nil {
				out.Close()
				if c := context.Cause(ctx); c != nil && !errors.Is(c, context.Canceled) {
					return c
				}
				return netError(rerr)
			}
		}
		if err := out.Close(); err != nil {
			return permanent{errors.New("écriture impossible (disque plein ?)")}
		}
	}

	info, err := os.Stat(part)
	if err != nil {
		return err
	}
	if j.Size > 0 && info.Size() != j.Size {
		if info.Size() > j.Size {
			os.Remove(part)
		}
		return errors.New("fichier reçu incomplet")
	}
	if want != "" && hex.EncodeToString(h.Sum(nil)) != want {
		os.Remove(part)
		return errCorrupt
	}
	if err := os.Rename(part, j.dest); err != nil {
		return permanent{errors.New("impossible de finaliser le fichier (est-il ouvert ailleurs ?)")}
	}
	if j.Size == 0 {
		m.set(j, func() { j.Size = info.Size() })
	}
	return nil
}
