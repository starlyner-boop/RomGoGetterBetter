package main

import (
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"sync"
)

// Les groupes gardent les noms et le format de RomGoGetter : les deux
// applications peuvent partager les mêmes fichiers.
const (
	groupsFile   = "RomGoGetter_groups.json"
	datFile      = "RomGoGetter_dat_groups.json"
	oldSettings  = "RomGoGetter_settings.json"
	settingsFile = "Tiroir_settings.json"
)

type Settings struct {
	Dest      string `json:"dest"`
	Lang      string `json:"lang"`
	Strict    bool   `json:"strict"`
	Parallel  int    `json:"parallel"`
	CheckMD5  bool   `json:"checkMD5"`
	Recursive bool   `json:"recursive"`
	Group     string `json:"group"`
	Access    string `json:"access"`
	Secret    string `json:"secret"`
}

type Store struct {
	mu       sync.Mutex
	dir      string
	Settings Settings
	Groups   map[string]string
	Dats     map[string]string
}

func readJSON(p string, v any) error {
	b, err := os.ReadFile(p)
	if err != nil {
		return err
	}
	return json.Unmarshal([]byte(strings.TrimPrefix(string(b), "\ufeff")), v)
}

// writeJSON remplace le fichier d'un coup et garde la version précédente en .bak.
func writeJSON(p string, v any) error {
	b, err := json.MarshalIndent(v, "", "  ")
	if err != nil {
		return err
	}
	if err := os.WriteFile(p+".tmp", b, 0o600); err != nil {
		return errors.New("enregistrement impossible dans " + filepath.Dir(p))
	}
	if old, err := os.ReadFile(p); err == nil {
		os.WriteFile(p+".bak", old, 0o600)
	}
	if err := os.Rename(p+".tmp", p); err != nil {
		return errors.New("enregistrement impossible dans " + filepath.Dir(p))
	}
	return nil
}

func openStore(dir string) (*Store, error) {
	s := &Store{dir: dir, Groups: map[string]string{}, Dats: map[string]string{}}
	s.Settings = Settings{Lang: "Fr", Parallel: 3, CheckMD5: true}
	for name, v := range map[string]any{groupsFile: &s.Groups, datFile: &s.Dats} {
		if err := readJSON(filepath.Join(dir, name), v); err != nil && !errors.Is(err, os.ErrNotExist) {
			return nil, errors.New("fichier illisible : " + name)
		}
	}
	err := readJSON(filepath.Join(dir, settingsFile), &s.Settings)
	if errors.Is(err, os.ErrNotExist) {
		var old struct {
			Dest     string `json:"dest_dir"`
			Group    string `json:"url_group"`
			Access   string `json:"access"`
			Secret   string `json:"secret"`
			Parallel int    `json:"parallel"`
		}
		if readJSON(filepath.Join(dir, oldSettings), &old) == nil {
			s.Settings.Dest, s.Settings.Group = old.Dest, old.Group
			s.Settings.Access, s.Settings.Secret = old.Access, old.Secret
			if old.Parallel > 0 {
				s.Settings.Parallel = old.Parallel
			}
		}
	} else if err != nil {
		return nil, errors.New("fichier illisible : " + settingsFile)
	}
	s.Settings.Parallel = min(max(s.Settings.Parallel, 1), 10)
	return s, nil
}

func (s *Store) saveSettings(v Settings) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	v.Parallel = min(max(v.Parallel, 1), 10)
	if err := writeJSON(filepath.Join(s.dir, settingsFile), v); err != nil {
		return err
	}
	s.Settings = v
	return nil
}

func (s *Store) settings() Settings {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.Settings
}

func (s *Store) auth() string {
	v := s.settings()
	if v.Access == "" || v.Secret == "" {
		return ""
	}
	return "LOW " + v.Access + ":" + v.Secret
}

func (s *Store) table(dat bool) (map[string]string, string) {
	if dat {
		return s.Dats, datFile
	}
	return s.Groups, groupsFile
}

// saveGroup crée, modifie ou renomme un groupe, sans jamais en écraser un autre.
func (s *Store) saveGroup(dat bool, old, name, lines string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	t, file := s.table(dat)
	name = strings.TrimSpace(name)
	lines = strings.Join(splitLines(lines), "\n")
	if name == "" {
		return errors.New("donnez un nom")
	}
	if _, exists := t[name]; exists && old != name {
		return errors.New("ce nom est déjà utilisé")
	}
	next := map[string]string{name: lines}
	for k, v := range t {
		if k != old && k != name {
			next[k] = v
		}
	}
	return s.replace(dat, next, file)
}

func (s *Store) deleteGroup(dat bool, name string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	t, file := s.table(dat)
	next := map[string]string{}
	for k, v := range t {
		if k != name {
			next[k] = v
		}
	}
	return s.replace(dat, next, file)
}

func (s *Store) replace(dat bool, next map[string]string, file string) error {
	if err := writeJSON(filepath.Join(s.dir, file), next); err != nil {
		return err
	}
	if dat {
		s.Dats = next
	} else {
		s.Groups = next
	}
	return nil
}

func splitLines(s string) []string {
	out := []string{}
	seen := map[string]bool{}
	for _, l := range strings.Split(s, "\n") {
		l = strings.Trim(strings.TrimSpace(l), `"`)
		if l != "" && !seen[l] {
			seen[l] = true
			out = append(out, l)
		}
	}
	return out
}
