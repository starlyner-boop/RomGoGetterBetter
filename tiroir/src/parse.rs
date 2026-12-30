//! Lecture des noms de fichiers (conventions No-Intro / Redump) et choix des versions.

use regex::Regex;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::LazyLock;

/// Un fichier proposé par une source.
#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub id: usize,
    pub name: String,
    pub size: u64,
    pub title: String,
    pub regions: Vec<String>,
    pub langs: Vec<String>,
    pub tags: Vec<String>,
    /// Bêta, démo, prototype…
    pub unwanted: bool,
    pub url: String,
    pub path: Option<PathBuf>,
    pub md5: String,
    pub(crate) stem: String,
    pub(crate) disc: String,
    pub(crate) version: Vec<u32>,
}

const REGIONS: &[(&str, &str)] = &[
    ("World", "En"), ("Europe", "En"), ("USA", "En"), ("UK", "En"), ("United Kingdom", "En"),
    ("Australia", "En"), ("Canada", "En"), ("New Zealand", "En"), ("Ireland", "En"), ("India", "En"),
    ("South Africa", "En"), ("France", "Fr"), ("Belgium", "Fr"), ("Germany", "De"), ("Austria", "De"),
    ("Spain", "Es"), ("Mexico", "Es"), ("Argentina", "Es"), ("Latin America", "Es"), ("Italy", "It"),
    ("Portugal", "Pt"), ("Brazil", "Pt"), ("Netherlands", "Nl"), ("Sweden", "Sv"), ("Norway", "No"),
    ("Denmark", "Da"), ("Finland", "Fi"), ("Poland", "Pl"), ("Russia", "Ru"), ("Greece", "El"),
    ("Czech", "Cs"), ("Hungary", "Hu"), ("Turkey", "Tr"), ("Japan", "Ja"), ("Korea", "Ko"),
    ("China", "Zh"), ("Taiwan", "Zh"), ("Hong Kong", "Zh"), ("Asia", ""), ("Scandinavia", ""),
    ("Switzerland", ""), ("Croatia", ""), ("Israel", ""), ("Unknown", ""),
];

const UNWANTED: &[&str] = &[
    "alpha", "beta", "bios", "debug", "demo", "enhancement chip", "kiosk", "pre-release", "preview", "program",
    "promo", "proto", "prototype", "possible proto", "sample", "taikenban", "tech demo", "test program", "trial",
];

const ARCHIVES: &[&str] = &["zip", "7z", "rar", "chd", "rvz", "cso"];

macro_rules! re {
    ($name:ident, $rx:literal) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($rx).unwrap());
    };
}
re!(GROUP, r"\(([^()]*)\)|\[([^\[\]]*)\]");
re!(LANG, r"^[A-Z][a-z](?:-[A-Z][A-Za-z]+)?(?:[,+] ?[A-Z][a-z](?:-[A-Z][A-Za-z]+)?)*$");
re!(DISC, r"(?i)^(?:disc|disk|dvd|cd|side|part) ?([0-9]+|[a-z])(?: of [0-9]+)?$");
re!(TRACK, r"(?i)^track ?[0-9]+$");
re!(REV, r"(?i)^rev ?([0-9]+(?:\.[0-9]+)*|[a-z])$");
re!(VERSION, r"(?i)^v?([0-9]+(?:\.[0-9]+)+)");
re!(DATE, r"^[0-9]{4}-[0-9]{2}-[0-9]{2}$");
re!(FAN, r"(?i)^T[-+ ]?(en|eng|english|fr|fre|french|de|ger|german|es|spa|spanish|it|ita|italian)\b");
re!(EXT, r"^[A-Za-z0-9_]{1,8}$");
re!(NUM, r"[0-9]+");

pub fn split_ext(name: &str) -> (&str, String) {
    match name.rsplit_once('.') {
        Some((stem, ext)) if EXT.is_match(ext) => (stem, ext.to_lowercase()),
        _ => (name, String::new()),
    }
}

fn numbers(s: &str) -> Vec<u32> {
    NUM.find_iter(s).filter_map(|m| m.as_str().parse().ok()).collect()
}

fn region_lang(r: &str) -> Option<&'static str> {
    REGIONS.iter().find(|(n, _)| *n == r).map(|(_, l)| *l)
}

fn parse_regions(token: &str) -> Option<Vec<String>> {
    token.split(',').map(|p| region_lang(p.trim()).map(|_| p.trim().to_string())).collect()
}

fn add(list: &mut Vec<String>, v: &str) {
    if !list.iter().any(|x| x == v) {
        list.push(v.to_string());
    }
}

/// Lit « Titre (Région) (Langues) (Disc 1) (Rev 1).zip ».
pub fn parse_name(name: &str) -> Entry {
    let mut e = Entry { name: name.to_string(), ..Default::default() };
    let (stem, _) = split_ext(name);
    let mut first = stem.len();
    let mut kept = stem.to_string();
    for c in GROUP.captures_iter(stem) {
        let whole = c.get(0).unwrap();
        if whole.start() > 0 {
            first = first.min(whole.start());
        }
        let t = c.get(1).or(c.get(2)).unwrap().as_str().trim();
        let low = t.to_lowercase();
        if t.is_empty() {
        } else if TRACK.is_match(t) {
            kept = kept.replacen(whole.as_str(), "", 1);
        } else if let Some(d) = DISC.captures(t) {
            e.disc = d[1].to_lowercase();
            e.tags.push(t.into());
        } else if let (true, Some(r)) = (e.regions.is_empty(), parse_regions(t)) {
            e.regions = r;
        } else if LANG.is_match(t) {
            t.split([',', '+']).for_each(|l| add(&mut e.langs, &l.trim()[..2]));
        } else if let Some(f) = FAN.captures(t) {
            let lang = match &f[1].to_lowercase()[..2] {
                "en" => "En",
                "fr" => "Fr",
                "de" | "ge" => "De",
                "es" | "sp" => "Es",
                _ => "It",
            };
            add(&mut e.langs, lang);
            e.tags.push(t.into());
        } else {
            if let Some(r) = REV.captures(t) {
                let n = numbers(&r[1]);
                e.version = vec![1];
                if n.is_empty() {
                    e.version.push(r[1].to_lowercase().as_bytes()[0] as u32 - 96);
                } else {
                    e.version.extend(n);
                }
            } else if e.version.is_empty() {
                if let Some(v) = VERSION.captures(t) {
                    e.version = [vec![1], numbers(&v[1])].concat();
                } else if DATE.is_match(t) {
                    e.version = [vec![0], numbers(t)].concat();
                }
            }
            e.unwanted |= UNWANTED
                .iter()
                .any(|u| low == *u || low.starts_with(&format!("{u} ")) || low.ends_with(&format!(" {u}")));
            e.tags.push(t.into());
        }
    }
    e.title = stem[..first].trim().to_string();
    e.stem = kept.trim().to_lowercase();
    e
}

impl Entry {
    fn speaks(&self, lang: &str) -> bool {
        if self.langs.is_empty() {
            self.regions.iter().any(|r| region_lang(r) == Some(lang))
        } else {
            self.langs.iter().any(|l| l == lang)
        }
    }

    fn lang_score(&self, lang: &str) -> u8 {
        match () {
            _ if self.speaks(lang) => 2,
            _ if self.speaks("En") => 1,
            _ => 0,
        }
    }

    fn region_score(&self, lang: &str) -> usize {
        let order = if lang == "En" { ["World", "USA", "Europe"] } else { ["Europe", "World", "USA"] };
        let score = |r: &String| {
            if lang != "En" && region_lang(r) == Some(lang) {
                return 10;
            }
            order.iter().position(|o| o == r).map_or(0, |i| 5 - i)
        };
        self.regions.iter().map(score).max().unwrap_or(0)
    }

    /// Ordre de préférence entre deux révisions du même disque.
    fn release_cmp(&self, o: &Entry) -> Ordering {
        self.version.cmp(&o.version).then(o.tags.len().cmp(&self.tags.len())).then_with(|| o.stem.cmp(&self.stem))
    }
}

/// Garde une seule version de chaque jeu, avec tous ses disques.
pub fn pick_best(entries: &[Entry], lang: &str, strict: bool) -> HashSet<usize> {
    let mut games: HashMap<String, Vec<&Entry>> = HashMap::new();
    for e in entries.iter().filter(|e| !e.unwanted && !(strict && e.lang_score(lang) == 0)) {
        games.entry(e.title.to_lowercase()).or_default().push(e);
    }
    let mut out = HashSet::new();
    for list in games.values() {
        // Une édition = mêmes régions et langues ; elle peut compter plusieurs disques.
        let mut editions: BTreeMap<(String, String), Vec<&Entry>> = BTreeMap::new();
        for e in list {
            editions.entry((e.regions.join(","), e.langs.join(","))).or_default().push(e);
        }
        let edition = editions
            .values()
            .rev()
            .max_by_key(|v| {
                let discs: HashSet<_> = v.iter().map(|e| &e.disc).collect();
                (v[0].lang_score(lang), discs.len(), v[0].region_score(lang), v[0].langs.len())
            })
            .unwrap();
        let mut discs: HashMap<&str, Vec<&Entry>> = HashMap::new();
        for e in edition {
            discs.entry(&e.disc).or_default().push(e);
        }
        for files in discs.values() {
            let best = files.iter().max_by(|a, b| a.release_cmp(b)).unwrap();
            let same: Vec<_> = files.iter().filter(|e| e.stem == best.stem).collect();
            // .cue et .bin vont ensemble, mais un même jeu en .zip et .7z ne compte qu'une fois.
            match same.iter().find(|e| ARCHIVES.contains(&split_ext(&e.name).1.as_str())) {
                Some(archive) => drop(out.insert(archive.id)),
                None => out.extend(same.iter().map(|e| e.id)),
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let e = parse_name("Blue Comet (Europe) (En,Fr,De) (Disc 2) (Rev 1).zip");
        assert_eq!((e.title.as_str(), e.disc.as_str()), ("Blue Comet", "2"));
        assert_eq!((e.langs, e.regions, e.version), (vec!["En".into(), "Fr".into(), "De".into()], vec!["Europe".to_string()], vec![1, 1]));
        for (n, bad) in [
            ("A (USA) (Beta 2).zip", true),
            ("A (Japan) (Kiosk Demo).zip", true),
            ("[BIOS] Console (World).zip", true),
            ("Demolition Day (USA).zip", false),
            ("A (USA).zip", false),
        ] {
            assert_eq!(parse_name(n).unwanted, bad, "{n}");
        }
        assert_eq!(parse_name("Mr. Robot 2.5 (USA)").title, "Mr. Robot 2.5");
        assert_eq!(parse_name("Été (É) 日本.zip").title, "Été");
    }

    #[test]
    fn best() {
        let cases: &[(&str, bool, &[&str], &[usize])] = &[
            ("Fr", false, &["A (USA).zip", "A (Europe) (En,Fr).zip", "A (Japan).zip"], &[1]),
            ("Fr", false, &["A (France).zip", "A (Europe) (En,Fr).zip"], &[0]),
            ("En", false, &["A (France).zip", "A (USA).zip", "A (USA) (Rev 2).zip", "A (USA) (Rev 10).zip"], &[3]),
            ("Fr", false, &["A (USA) (Beta).zip"], &[]),
            ("Fr", false, &["A (Japan).zip"], &[0]),
            ("Fr", true, &["A (Japan).zip"], &[]),
            ("Fr", false, &["A (USA) (Disc 1).zip", "A (USA) (Disc 1) (Rev 1).zip", "A (USA) (Disc 2).zip", "A (Japan) (Disc 1).zip"], &[1, 2]),
            ("Fr", false, &["A (USA) (Track 1).bin", "A (USA) (Track 2).bin", "A (USA).cue"], &[0, 1, 2]),
            ("Fr", false, &["A (USA).7z", "A (USA).zip"], &[0]),
            ("Fr", false, &["A (Japan) [T-Fr by X].zip", "A (Japan).zip"], &[0]),
        ];
        for (lang, strict, names, want) in cases {
            let list: Vec<_> = names.iter().enumerate().map(|(id, n)| Entry { id, ..parse_name(n) }).collect();
            assert_eq!(pick_best(&list, lang, *strict), want.iter().copied().collect(), "{names:?}");
        }
    }
}
