package main

import (
	"context"
	"encoding/json"
	"encoding/xml"
	"errors"
	"fmt"
	"html"
	"io"
	"io/fs"
	"net/http"
	"net/url"
	"os"
	"path"
	"path/filepath"
	"regexp"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"
)

// SourceResult résume la lecture d'une ligne du groupe.
type SourceResult struct {
	Line  string `json:"line"`
	Count int    `json:"count"`
	Error string `json:"error,omitempty"`
}

type Fetcher struct {
	client *http.Client
	ia     string // base d'archive.org, remplaçable dans les tests
	auth   func() string
}

func newFetcher(auth func() string) *Fetcher {
	t := http.DefaultTransport.(*http.Transport).Clone()
	t.ResponseHeaderTimeout = 45 * time.Second
	t.MaxIdleConnsPerHost = 16
	return &Fetcher{client: &http.Client{Transport: t}, ia: "https://archive.org", auth: auth}
}

func isArchiveHost(h string) bool { return h == "archive.org" || strings.HasSuffix(h, ".archive.org") }

func (f *Fetcher) request(ctx context.Context, u string) (*http.Request, error) {
	req, err := http.NewRequestWithContext(ctx, "GET", u, nil)
	if err != nil {
		return nil, errors.New("adresse invalide")
	}
	req.Header.Set("User-Agent", "Tiroir/1.0")
	if a := f.auth(); a != "" && req.URL.Scheme == "https" && isArchiveHost(req.URL.Hostname()) {
		req.Header.Set("Authorization", a)
	}
	return req, nil
}

func httpError(code int) error {
	switch {
	case code == 401 || code == 403:
		return errors.New("accès réservé par le site")
	case code == 404 || code == 410:
		return errors.New("page introuvable (supprimée ou déplacée)")
	case code == 429:
		return errors.New("trop de demandes, réessayez dans quelques minutes")
	case code >= 500:
		return fmt.Errorf("le site est en panne ou saturé (erreur %d)", code)
	}
	return fmt.Errorf("réponse inattendue du site (%d)", code)
}

func netError(err error) error {
	var ue *url.Error
	if errors.Is(err, context.Canceled) {
		return err
	}
	if errors.As(err, &ue) {
		if ue.Timeout() {
			return errors.New("le site ne répond pas")
		}
		return errors.New("connexion impossible : " + ue.Err.Error())
	}
	return err
}

// get lit une page entière, avec un nouvel essai si le site est saturé.
func (f *Fetcher) get(ctx context.Context, u string) ([]byte, error) {
	ctx, cancel := context.WithTimeout(ctx, 2*time.Minute)
	defer cancel()
	var last error
	for try := 0; try < 3; try++ {
		if try > 0 {
			select {
			case <-ctx.Done():
				return nil, last
			case <-time.After(time.Duration(try) * 1500 * time.Millisecond):
			}
		}
		req, err := f.request(ctx, u)
		if err != nil {
			return nil, err
		}
		res, err := f.client.Do(req)
		if err != nil {
			last = netError(err)
			continue
		}
		body, err := io.ReadAll(io.LimitReader(res.Body, 256<<20))
		res.Body.Close()
		if res.StatusCode != 200 {
			last = httpError(res.StatusCode)
			if res.StatusCode >= 500 || res.StatusCode == 429 {
				continue
			}
			return nil, last
		}
		if err != nil {
			last = netError(err)
			continue
		}
		return body, nil
	}
	return nil, last
}

var skippedExt = map[string]bool{
	".xml": true, ".sqlite": true, ".torrent": true, ".txt": true, ".md": true, ".nfo": true, ".html": true,
	".htm": true, ".json": true, ".log": true, ".md5": true, ".sha1": true, ".sfv": true, ".dat": true,
	".jpg": true, ".jpeg": true, ".png": true, ".gif": true, ".webp": true, ".pdf": true, ".url": true,
	".lnk": true, ".part": true, ".tmp": true, ".ini": true, ".db": true, ".css": true, ".js": true,
}

func wanted(name string) bool {
	_, ext := splitExt(name)
	return name != "" && !strings.HasPrefix(name, ".") && !skippedExt[ext]
}

func escapePath(p string) string {
	parts := strings.Split(p, "/")
	for i, s := range parts {
		parts[i] = url.PathEscape(s)
	}
	return strings.Join(parts, "/")
}

// read choisit le bon lecteur pour une ligne : dossier, archive.org ou page web.
func (f *Fetcher) read(ctx context.Context, line string, recursive bool) ([]Entry, error) {
	if !strings.HasPrefix(line, "http://") && !strings.HasPrefix(line, "https://") {
		return readFolder(line, recursive)
	}
	u, err := url.Parse(line)
	if err != nil || u.Host == "" {
		return nil, errors.New("adresse invalide")
	}
	host := strings.TrimPrefix(u.Hostname(), "www.")
	if host == "lolroms.com" || host == "minerva-archive.org" {
		return nil, errors.New("site non pris en charge par Tiroir")
	}
	if isArchiveHost(host) {
		if strings.HasSuffix(u.Path, "/view_archive.php") {
			return f.readZipView(ctx, line)
		}
		parts := strings.SplitN(strings.Trim(u.Path, "/"), "/", 3)
		if len(parts) >= 2 && (parts[0] == "download" || parts[0] == "details") {
			sub := ""
			if len(parts) == 3 && parts[0] == "download" {
				sub = strings.Trim(parts[2], "/")
			}
			if _, ext := splitExt(sub); ext == ".zip" || ext == ".7z" || ext == ".rar" {
				return f.readZipView(ctx, line)
			}
			return f.readItem(ctx, parts[1], sub)
		}
		return nil, errors.New("adresse archive.org non reconnue (attendu : archive.org/download/…)")
	}
	return f.readIndex(ctx, line)
}

func (f *Fetcher) readItem(ctx context.Context, id, sub string) ([]Entry, error) {
	body, err := f.get(ctx, f.ia+"/metadata/"+url.PathEscape(id))
	if err != nil {
		return nil, err
	}
	var item struct {
		Dark  bool `json:"is_dark"`
		Files []struct {
			Name, Source, Size, MD5 string
		}
	}
	if err := json.Unmarshal(body, &item); err != nil {
		return nil, errors.New("réponse illisible d'archive.org")
	}
	if item.Dark {
		return nil, errors.New("collection retirée d'archive.org")
	}
	if len(item.Files) == 0 {
		return nil, errors.New("collection introuvable sur archive.org")
	}
	var out []Entry
	for _, x := range item.Files {
		if x.Source != "original" || (sub != "" && !strings.HasPrefix(x.Name, sub+"/")) {
			continue
		}
		name := path.Base(x.Name)
		if !wanted(name) {
			continue
		}
		e := parseName(name)
		e.Size, _ = strconv.ParseInt(x.Size, 10, 64)
		e.md5 = strings.ToLower(x.MD5)
		e.url = f.ia + "/download/" + url.PathEscape(id) + "/" + escapePath(x.Name)
		out = append(out, e)
	}
	return out, nil
}

var (
	rowRe     = regexp.MustCompile(`(?s)<tr>(.*?)</tr>`)
	anchorRe  = regexp.MustCompile(`(?is)<a\s[^>]*?href\s*=\s*["']([^"']+)["'][^>]*>(.*?)</a>([^<]*)`)
	zipSizeRe = regexp.MustCompile(`id="size"[^>]*>\s*([0-9]+)`)
	indexRe   = regexp.MustCompile(`(?i)index of|directory listing|<pre>`)
	exactSzRe = regexp.MustCompile(`\s([0-9]+)\s*$`)
)

// readZipView lit le contenu d'une archive affichée par archive.org.
func (f *Fetcher) readZipView(ctx context.Context, line string) ([]Entry, error) {
	body, err := f.get(ctx, line)
	if err != nil {
		return nil, err
	}
	base, _ := url.Parse(f.ia)
	var out []Entry
	for _, row := range rowRe.FindAllStringSubmatch(string(body), -1) {
		a := anchorRe.FindStringSubmatch(row[1])
		if a == nil {
			continue
		}
		ref, err := base.Parse(html.UnescapeString(a[1]))
		name := path.Base(strings.TrimSpace(html.UnescapeString(a[2])))
		if err != nil || !isArchiveHost(ref.Hostname()) || !wanted(name) {
			continue
		}
		e := parseName(name)
		if s := zipSizeRe.FindStringSubmatch(row[1]); s != nil {
			e.Size, _ = strconv.ParseInt(s[1], 10, 64)
		}
		e.url = ref.String()
		out = append(out, e)
	}
	if len(out) == 0 {
		return nil, errors.New("aucun fichier lisible dans cette archive")
	}
	return out, nil
}

// readIndex lit la page de dossier d'un serveur web (Apache, nginx, NAS…).
func (f *Fetcher) readIndex(ctx context.Context, line string) ([]Entry, error) {
	body, err := f.get(ctx, line)
	if err != nil {
		return nil, err
	}
	if !indexRe.Match(body) {
		return nil, errors.New("cette page n'est pas une liste de fichiers")
	}
	base, _ := url.Parse(line)
	if !strings.HasSuffix(base.Path, "/") {
		base.Path += "/"
		base.RawPath = ""
	}
	base.RawQuery, base.Fragment = "", ""
	var out []Entry
	for _, a := range anchorRe.FindAllStringSubmatch(string(body), -1) {
		ref, err := base.Parse(html.UnescapeString(a[1]))
		if err != nil || ref.Host != base.Host || ref.RawQuery != "" {
			continue
		}
		name, ok := strings.CutPrefix(ref.Path, base.Path)
		if !ok || strings.Contains(name, "/") || !wanted(name) {
			continue
		}
		e := parseName(name)
		if s := exactSzRe.FindStringSubmatch(a[3]); s != nil {
			e.Size, _ = strconv.ParseInt(s[1], 10, 64)
		}
		e.url = ref.String()
		out = append(out, e)
	}
	return out, nil
}

func readFolder(dir string, recursive bool) ([]Entry, error) {
	info, err := os.Stat(dir)
	if err != nil {
		return nil, errors.New("dossier introuvable")
	}
	if !info.IsDir() {
		return nil, errors.New("ce n'est pas un dossier")
	}
	var out []Entry
	err = filepath.WalkDir(dir, func(p string, d fs.DirEntry, err error) error {
		if err != nil {
			if p == dir {
				return err
			}
			return nil
		}
		if d.IsDir() {
			if p != dir && !recursive {
				return fs.SkipDir
			}
			return nil
		}
		info, err := os.Stat(p)
		if err != nil || !info.Mode().IsRegular() || !wanted(d.Name()) {
			return nil
		}
		e := parseName(d.Name())
		e.Size, e.path, e.Local = info.Size(), p, true
		out = append(out, e)
		return nil
	})
	if err != nil {
		return nil, errors.New("dossier illisible")
	}
	return out, nil
}

// scan lit toutes les lignes en parallèle et fusionne les résultats.
// Un même nom n'apparaît qu'une fois ; un fichier local est prioritaire.
func (f *Fetcher) scan(ctx context.Context, lines []string, recursive bool, progress func(done, total int)) ([]Entry, []SourceResult) {
	results := make([]SourceResult, len(lines))
	lists := make([][]Entry, len(lines))
	sem := make(chan struct{}, 6)
	var wg sync.WaitGroup
	var mu sync.Mutex
	done := 0
	for i, line := range lines {
		wg.Add(1)
		go func() {
			defer wg.Done()
			sem <- struct{}{}
			defer func() { <-sem }()
			results[i].Line = line
			if ctx.Err() != nil {
				return
			}
			list, err := f.read(ctx, line, recursive)
			if err != nil {
				results[i].Error = err.Error()
			}
			lists[i], results[i].Count = list, len(list)
			mu.Lock()
			done++
			progress(done, len(lines))
			mu.Unlock()
		}()
	}
	wg.Wait()
	seen := map[string]int{}
	all := []Entry{}
	for _, list := range lists {
		for _, e := range list {
			key := strings.ToLower(e.Name)
			if at, dup := seen[key]; dup {
				if e.Local && !all[at].Local {
					all[at] = e
				}
				continue
			}
			seen[key] = len(all)
			all = append(all, e)
		}
	}
	sort.SliceStable(all, func(i, j int) bool { return strings.ToLower(all[i].Name) < strings.ToLower(all[j].Name) })
	for i := range all {
		all[i].ID = i
	}
	return all, results
}

// datNames lit des fichiers DAT (No-Intro, Redump) et rend les noms sans extension.
func (f *Fetcher) datNames(ctx context.Context, lines []string) (map[string]bool, error) {
	names := map[string]bool{}
	for _, line := range lines {
		var body []byte
		var err error
		if strings.HasPrefix(line, "http://") || strings.HasPrefix(line, "https://") {
			body, err = f.get(ctx, line)
		} else {
			body, err = os.ReadFile(line)
		}
		if err != nil {
			return nil, fmt.Errorf("DAT illisible (%s) : %w", path.Base(line), err)
		}
		dec := xml.NewDecoder(strings.NewReader(string(body)))
		dec.Strict = false
		for {
			tok, err := dec.Token()
			if err == io.EOF {
				break
			}
			if err != nil {
				return nil, fmt.Errorf("DAT invalide (%s)", path.Base(line))
			}
			el, ok := tok.(xml.StartElement)
			if !ok {
				continue
			}
			switch el.Name.Local {
			case "game", "machine", "rom":
				for _, a := range el.Attr {
					if a.Name.Local == "name" {
						n := a.Value
						if el.Name.Local == "rom" {
							n, _ = splitExt(n)
						}
						names[strings.ToLower(n)] = true
					}
				}
			}
		}
	}
	if len(names) == 0 {
		return nil, errors.New("aucun jeu trouvé dans ce DAT")
	}
	return names, nil
}

func matchDat(entries []Entry, names map[string]bool) []int {
	out := []int{}
	for _, e := range entries {
		stem, _ := splitExt(e.Name)
		if names[strings.ToLower(stem)] {
			out = append(out, e.ID)
		}
	}
	return out
}
