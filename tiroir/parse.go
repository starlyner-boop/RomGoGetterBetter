package main

import (
	"path"
	"regexp"
	"sort"
	"strconv"
	"strings"
)

// Entry est un fichier proposé par une source.
type Entry struct {
	ID       int      `json:"id"`
	Name     string   `json:"name"`
	Size     int64    `json:"size"`
	Title    string   `json:"title"`
	Regions  []string `json:"regions"`
	Langs    []string `json:"langs"`
	Tags     []string `json:"tags"`
	Unwanted bool     `json:"unwanted"` // bêta, démo, prototype…
	Local    bool     `json:"local"`

	url, path, md5 string
	stem           string // nom sans extension ni numéro de piste
	disc           string
	version        []int
}

// regionLang associe chaque région connue à la langue qu'elle implique.
var regionLang = map[string]string{
	"World": "En", "Europe": "En", "USA": "En", "UK": "En", "United Kingdom": "En",
	"Australia": "En", "Canada": "En", "New Zealand": "En", "Ireland": "En",
	"France": "Fr", "Belgium": "Fr", "Switzerland": "", "Germany": "De", "Austria": "De",
	"Spain": "Es", "Mexico": "Es", "Argentina": "Es", "Latin America": "Es", "Italy": "It",
	"Portugal": "Pt", "Brazil": "Pt", "Netherlands": "Nl", "Sweden": "Sv", "Norway": "No",
	"Denmark": "Da", "Finland": "Fi", "Scandinavia": "", "Poland": "Pl", "Russia": "Ru",
	"Greece": "El", "Croatia": "", "Czech": "Cs", "Hungary": "Hu", "Turkey": "Tr", "India": "En",
	"Israel": "", "South Africa": "En", "Japan": "Ja", "Korea": "Ko", "China": "Zh",
	"Taiwan": "Zh", "Hong Kong": "Zh", "Asia": "", "Unknown": "",
}

var unwantedTags = []string{
	"alpha", "beta", "bios", "debug", "demo", "enhancement chip", "kiosk", "pre-release", "preview",
	"program", "promo", "proto", "prototype", "possible proto", "sample", "taikenban", "tech demo",
	"test program", "trial",
}

var (
	groupRe   = regexp.MustCompile(`\(([^()]*)\)|\[([^\[\]]*)\]`)
	langRe    = regexp.MustCompile(`^[A-Z][a-z](?:-[A-Z][A-Za-z]+)?(?:[,+] ?[A-Z][a-z](?:-[A-Z][A-Za-z]+)?)*$`)
	discRe    = regexp.MustCompile(`(?i)^(?:disc|disk|dvd|cd|side|part) ?([0-9]+|[a-z])(?: of [0-9]+)?$`)
	trackRe   = regexp.MustCompile(`(?i)^track ?[0-9]+$`)
	revRe     = regexp.MustCompile(`(?i)^rev ?([0-9]+(?:\.[0-9]+)*|[a-z])$`)
	versionRe = regexp.MustCompile(`(?i)^v?([0-9]+(?:\.[0-9]+)+)`)
	dateRe    = regexp.MustCompile(`^([0-9]{4})-([0-9]{2})-([0-9]{2})$`)
	fanRe     = regexp.MustCompile(`(?i)^T[-+ ]?(en|eng|english|fr|fre|french|de|ger|german|es|spa|spanish|it|ita|italian)\b`)
	splitRe   = regexp.MustCompile(`[,+] ?`)
	extRe     = regexp.MustCompile(`^\.[A-Za-z0-9_]{1,8}$`)
	numRe     = regexp.MustCompile(`[0-9]+`)
)

var fanLang = map[string]string{"en": "En", "fr": "Fr", "de": "De", "ge": "De", "es": "Es", "sp": "Es", "it": "It"}

func splitExt(name string) (string, string) {
	ext := path.Ext(name)
	if !extRe.MatchString(ext) {
		return name, ""
	}
	return strings.TrimSuffix(name, ext), strings.ToLower(ext)
}

func ints(s string) []int {
	var out []int
	for _, n := range numRe.FindAllString(s, -1) {
		v, _ := strconv.Atoi(n)
		out = append(out, v)
	}
	return out
}

func compareInts(a, b []int) int {
	for i := 0; i < len(a) || i < len(b); i++ {
		var x, y int
		if i < len(a) {
			x = a[i]
		}
		if i < len(b) {
			y = b[i]
		}
		if x != y {
			return x - y
		}
	}
	return 0
}

func parseRegions(token string) []string {
	parts := strings.Split(token, ",")
	for i, p := range parts {
		parts[i] = strings.TrimSpace(p)
		if _, ok := regionLang[parts[i]]; !ok {
			return nil
		}
	}
	return parts
}

func addUnique(list []string, v string) []string {
	for _, x := range list {
		if x == v {
			return list
		}
	}
	return append(list, v)
}

// parseName lit les conventions No-Intro / Redump : « Titre (Région) (Langues) (Rev 1) ».
func parseName(name string) Entry {
	e := Entry{Name: name, Regions: []string{}, Langs: []string{}, Tags: []string{}}
	stem, _ := splitExt(name)
	first := len(stem)
	kept := stem
	for _, m := range groupRe.FindAllStringSubmatchIndex(stem, -1) {
		if m[0] < first && m[0] > 0 {
			first = m[0]
		}
		var t string
		if m[2] >= 0 {
			t = stem[m[2]:m[3]]
		} else {
			t = stem[m[4]:m[5]]
		}
		t = strings.TrimSpace(t)
		low := strings.ToLower(t)
		switch {
		case t == "":
		case trackRe.MatchString(t):
			kept = strings.Replace(kept, stem[m[0]:m[1]], "", 1)
		case discRe.MatchString(t):
			e.disc = strings.ToLower(discRe.FindStringSubmatch(t)[1])
			e.Tags = append(e.Tags, t)
		case len(e.Regions) == 0 && parseRegions(t) != nil:
			e.Regions = parseRegions(t)
		case langRe.MatchString(t):
			for _, l := range splitRe.Split(t, -1) {
				e.Langs = addUnique(e.Langs, l[:2])
			}
		case fanRe.MatchString(t):
			e.Langs = addUnique(e.Langs, fanLang[strings.ToLower(fanRe.FindStringSubmatch(t)[1])[:2]])
			e.Tags = append(e.Tags, t)
		default:
			if r := revRe.FindStringSubmatch(t); r != nil {
				if n := ints(r[1]); n != nil {
					e.version = append([]int{1}, n...)
				} else {
					e.version = []int{1, int(strings.ToLower(r[1])[0]-'a') + 1}
				}
			} else if v := versionRe.FindStringSubmatch(t); v != nil && e.version == nil {
				e.version = append([]int{1}, ints(v[1])...)
			} else if dateRe.MatchString(t) && e.version == nil {
				e.version = append([]int{0}, ints(t)...)
			}
			for _, u := range unwantedTags {
				if low == u || strings.HasPrefix(low, u+" ") || strings.HasSuffix(low, " "+u) {
					e.Unwanted = true
				}
			}
			e.Tags = append(e.Tags, t)
		}
	}
	e.Title = strings.TrimSpace(stem[:first])
	e.stem = strings.ToLower(strings.TrimSpace(kept))
	return e
}

// speaks indique si l'entrée est jouable dans la langue donnée.
func (e *Entry) speaks(lang string) bool {
	if len(e.Langs) > 0 {
		for _, l := range e.Langs {
			if l == lang {
				return true
			}
		}
		return false
	}
	for _, r := range e.Regions {
		if regionLang[r] == lang {
			return true
		}
	}
	return false
}

func (e *Entry) langScore(lang string) int {
	switch {
	case e.speaks(lang):
		return 2
	case e.speaks("En"):
		return 1
	}
	return 0
}

func (e *Entry) regionScore(lang string) int {
	order := []string{"Europe", "World", "USA"}
	if lang == "En" {
		order = []string{"World", "USA", "Europe"}
	}
	best := 0
	for _, r := range e.Regions {
		if regionLang[r] == lang && lang != "En" {
			return 10
		}
		for i, o := range order {
			if o == r && 5-i > best {
				best = 5 - i
			}
		}
	}
	return best
}

var archiveExt = map[string]bool{".zip": true, ".7z": true, ".rar": true, ".chd": true, ".rvz": true, ".cso": true}

// pickBest garde une seule version de chaque jeu, avec tous ses disques.
func pickBest(entries []Entry, lang string, strict bool) []int {
	games := map[string][]*Entry{}
	for i := range entries {
		e := &entries[i]
		if e.Unwanted || (strict && e.langScore(lang) == 0) {
			continue
		}
		key := strings.ToLower(e.Title)
		games[key] = append(games[key], e)
	}
	out := []int{}
	for _, list := range games {
		// Une édition = mêmes régions et langues ; elle peut compter plusieurs disques.
		editions := map[string][]*Entry{}
		for _, e := range list {
			k := strings.Join(e.Regions, ",") + "|" + strings.Join(e.Langs, ",")
			editions[k] = append(editions[k], e)
		}
		keys := make([]string, 0, len(editions))
		for k := range editions {
			keys = append(keys, k)
		}
		discs := func(k string) int {
			set := map[string]bool{}
			for _, e := range editions[k] {
				set[e.disc] = true
			}
			return len(set)
		}
		sort.Slice(keys, func(i, j int) bool {
			a, b := editions[keys[i]][0], editions[keys[j]][0]
			for _, d := range []int{
				a.langScore(lang) - b.langScore(lang),
				discs(keys[i]) - discs(keys[j]),
				a.regionScore(lang) - b.regionScore(lang),
				len(a.Langs) - len(b.Langs),
			} {
				if d != 0 {
					return d > 0
				}
			}
			return keys[i] < keys[j]
		})
		byDisc := map[string]map[string][]*Entry{}
		for _, e := range editions[keys[0]] {
			if byDisc[e.disc] == nil {
				byDisc[e.disc] = map[string][]*Entry{}
			}
			byDisc[e.disc][e.stem] = append(byDisc[e.disc][e.stem], e)
		}
		for _, releases := range byDisc {
			var best []*Entry
			for _, r := range releases {
				if best == nil || betterRelease(r[0], best[0]) {
					best = r
				}
			}
			out = append(out, releaseFiles(best)...)
		}
	}
	sort.Ints(out)
	return out
}

func betterRelease(a, b *Entry) bool {
	if c := compareInts(a.version, b.version); c != 0 {
		return c > 0
	}
	if len(a.Tags) != len(b.Tags) {
		return len(a.Tags) < len(b.Tags)
	}
	return a.stem < b.stem
}

// releaseFiles garde ensemble les fichiers liés (.cue + .bin), mais une seule
// archive quand la même version existe en plusieurs formats.
func releaseFiles(files []*Entry) []int {
	var ids []int
	for _, f := range files {
		if _, ext := splitExt(f.Name); archiveExt[ext] {
			return []int{f.ID}
		}
		ids = append(ids, f.ID)
	}
	return ids
}
