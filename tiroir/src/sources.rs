//! Lecture des sources : dossiers, archive.org et serveurs web.

use crate::parse::{parse_name, split_ext, Entry};
use futures_util::{stream, StreamExt};
use regex::Regex;
use reqwest::{Client, RequestBuilder, StatusCode, Url};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, RwLock};
use std::time::Duration;

#[derive(Clone)]
pub struct Fetcher {
    pub client: Client,
    /// Base d'archive.org, remplaçable dans les tests.
    pub ia: String,
    pub auth: Arc<RwLock<Option<String>>>,
}

#[derive(Clone, Debug)]
pub struct Problem {
    pub line: String,
    pub error: String,
}

pub struct ScanResult {
    pub entries: Vec<Entry>,
    pub problems: Vec<Problem>,
}

const SKIPPED: &[&str] = &[
    "xml", "sqlite", "torrent", "txt", "md", "nfo", "html", "htm", "json", "log", "md5", "sha1", "sfv", "dat", "jpg",
    "jpeg", "png", "gif", "webp", "pdf", "url", "lnk", "part", "tmp", "ini", "db", "css", "js",
];

fn wanted(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !SKIPPED.contains(&split_ext(name).1.as_str())
}

fn is_archive(host: &str) -> bool {
    host == "archive.org" || host.ends_with(".archive.org")
}

pub fn http_error(code: StatusCode) -> String {
    match code.as_u16() {
        401 | 403 => "accès réservé par le site".into(),
        404 | 410 => "introuvable (supprimé ou déplacé)".into(),
        429 => "trop de demandes, réessayez dans quelques minutes".into(),
        c if c >= 500 => format!("le site est en panne ou saturé (erreur {c})"),
        c => format!("réponse inattendue du site ({c})"),
    }
}

pub fn net_error(e: reqwest::Error) -> String {
    if e.is_timeout() { "le site ne répond pas" } else if e.is_connect() { "connexion au site impossible" } else { "connexion interrompue" }.into()
}

fn unescape(s: &str) -> String {
    quick_xml::escape::unescape_with(s, |e| match e {
        "nbsp" => Some(" "),
        "eacute" => Some("é"),
        _ => quick_xml::escape::resolve_predefined_entity(e),
    })
    .map(|c| c.into_owned())
    .unwrap_or_else(|_| s.replace("&amp;", "&"))
}

macro_rules! re {
    ($name:ident, $rx:literal) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($rx).unwrap());
    };
}
re!(ROW, r"(?s)<tr>(.*?)</tr>");
re!(ANCHOR, r#"(?is)<a\s[^>]*?href\s*=\s*["']([^"']+)["'][^>]*>(.*?)</a>([^<]*)"#);
re!(ZIP_SIZE, r#"id="size"[^>]*>\s*([0-9]+)"#);
re!(INDEX, r"(?i)index of|directory listing|<pre>");
re!(EXACT_SIZE, r"\s([0-9]+)\s*$");

fn number(rx: &Regex, s: &str) -> u64 {
    rx.captures(s).and_then(|c| c[1].parse().ok()).unwrap_or(0)
}

impl Fetcher {
    pub fn new() -> Self {
        let client = Client::builder()
            .user_agent("Tiroir/2.0")
            .connect_timeout(Duration::from_secs(20))
            .build()
            .expect("client HTTP");
        Fetcher { client, ia: "https://archive.org".into(), auth: Default::default() }
    }

    /// Les clés ne partent que vers archive.org, en HTTPS.
    pub fn request(&self, url: Url) -> RequestBuilder {
        let trusted = url.scheme() == "https" && is_archive(url.host_str().unwrap_or(""));
        let req = self.client.get(url);
        match self.auth.read().unwrap().as_ref() {
            Some(a) if trusted => req.header("Authorization", a),
            _ => req,
        }
    }

    async fn get(&self, url: Url) -> Result<String, String> {
        let mut last = String::new();
        for attempt in 0..3u64 {
            tokio::time::sleep(Duration::from_millis(attempt * 1500)).await;
            let res = match self.request(url.clone()).timeout(Duration::from_secs(90)).send().await {
                Ok(r) => r,
                Err(e) => {
                    last = net_error(e);
                    continue;
                }
            };
            let code = res.status();
            if code != StatusCode::OK {
                last = http_error(code);
                if code.is_server_error() || code == StatusCode::TOO_MANY_REQUESTS {
                    continue;
                }
                return Err(last);
            }
            match res.bytes().await {
                Ok(b) => return Ok(String::from_utf8_lossy(&b).into_owned()),
                Err(e) => last = net_error(e),
            }
        }
        Err(last)
    }

    async fn read(&self, line: String, recursive: bool) -> Result<Vec<Entry>, String> {
        if !line.starts_with("http://") && !line.starts_with("https://") {
            return tokio::task::spawn_blocking(move || read_folder(Path::new(&line), recursive)).await.map_err(|_| "dossier illisible")?;
        }
        let url = Url::parse(&line).map_err(|_| "adresse invalide")?;
        let host = url.host_str().unwrap_or("").trim_start_matches("www.").to_string();
        if host == "lolroms.com" || host == "minerva-archive.org" {
            return Err("site non pris en charge par Tiroir".into());
        }
        if !is_archive(&host) {
            return self.read_index(url).await;
        }
        if url.path().ends_with("/view_archive.php") {
            return self.read_zip(url).await;
        }
        let parts: Vec<String> = url
            .path_segments()
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            .map(|s| percent_decode(s))
            .collect();
        match parts.first().map(String::as_str) {
            Some("download") if parts.len() > 2 => {
                let sub = parts[2..].join("/");
                if ["zip", "7z", "rar"].contains(&split_ext(&sub).1.as_str()) {
                    return self.read_zip(url).await;
                }
                self.read_item(&parts[1], &sub).await
            }
            Some("download" | "details") if parts.len() > 1 => self.read_item(&parts[1], "").await,
            _ => Err("adresse archive.org non reconnue (attendu : archive.org/download/…)".into()),
        }
    }

    async fn read_item(&self, id: &str, sub: &str) -> Result<Vec<Entry>, String> {
        #[derive(Deserialize)]
        struct File {
            name: String,
            #[serde(default)]
            source: String,
            #[serde(default)]
            size: String,
            #[serde(default)]
            md5: String,
        }
        #[derive(Deserialize)]
        struct Item {
            #[serde(default)]
            is_dark: bool,
            #[serde(default)]
            files: Vec<File>,
        }
        let base = |kind: &str| {
            let mut u = Url::parse(&self.ia).unwrap();
            u.path_segments_mut().unwrap().extend([kind, id]);
            u
        };
        let body = self.get(base("metadata")).await?;
        let item: Item = serde_json::from_str(&body).map_err(|_| "réponse illisible d'archive.org")?;
        if item.is_dark {
            return Err("collection retirée d'archive.org".into());
        }
        if item.files.is_empty() {
            return Err("collection introuvable sur archive.org".into());
        }
        let prefix = if sub.is_empty() { String::new() } else { format!("{sub}/") };
        let mut out = Vec::new();
        for f in item.files {
            let name = f.name.rsplit('/').next().unwrap_or("");
            if f.source != "original" || !f.name.starts_with(&prefix) || !wanted(name) {
                continue;
            }
            let mut url = base("download");
            url.path_segments_mut().unwrap().extend(f.name.split('/'));
            out.push(Entry { size: f.size.parse().unwrap_or(0), md5: f.md5.to_lowercase(), url: url.into(), ..parse_name(name) });
        }
        Ok(out)
    }

    /// Contenu d'une archive affiché par archive.org.
    async fn read_zip(&self, url: Url) -> Result<Vec<Entry>, String> {
        let body = self.get(url).await?;
        let base = Url::parse(&self.ia).unwrap();
        let mut out = Vec::new();
        for row in ROW.captures_iter(&body) {
            let Some(a) = ANCHOR.captures(&row[1]) else { continue };
            let label = unescape(a[2].trim());
            let name = label.rsplit('/').next().unwrap_or("");
            match base.join(&unescape(&a[1])) {
                Ok(u) if is_archive(u.host_str().unwrap_or("")) && wanted(name) => {
                    out.push(Entry { size: number(&ZIP_SIZE, &row[1]), url: u.into(), ..parse_name(name) })
                }
                _ => {}
            }
        }
        if out.is_empty() { Err("aucun fichier lisible dans cette archive".into()) } else { Ok(out) }
    }

    /// Page de dossier d'un serveur web (Apache, nginx, NAS…).
    async fn read_index(&self, mut url: Url) -> Result<Vec<Entry>, String> {
        let body = self.get(url.clone()).await?;
        if !INDEX.is_match(&body) {
            return Err("cette page n'est pas une liste de fichiers".into());
        }
        url.set_query(None);
        url.set_fragment(None);
        if !url.path().ends_with('/') {
            let p = format!("{}/", url.path());
            url.set_path(&p);
        }
        let folder = percent_decode(url.path());
        let mut out = Vec::new();
        for a in ANCHOR.captures_iter(&body) {
            let Ok(u) = url.join(&unescape(&a[1])) else { continue };
            if u.origin() != url.origin() || u.query().is_some() {
                continue;
            }
            let path = percent_decode(u.path());
            if let Some(name) = path.strip_prefix(&folder).filter(|n| !n.contains('/') && wanted(n)) {
                out.push(Entry { size: number(&EXACT_SIZE, &a[3]), url: u.to_string(), ..parse_name(name) });
            }
        }
        Ok(out)
    }

    /// Lit toutes les sources en parallèle. Un même nom n'apparaît qu'une fois,
    /// et un fichier local passe avant un fichier distant.
    pub async fn scan(&self, lines: Vec<String>, recursive: bool, done: Arc<AtomicUsize>) -> ScanResult {
        let results: Vec<_> = stream::iter(lines)
            .map(|line| {
                let done = done.clone();
                async move {
                    let r = self.read(line.clone(), recursive).await;
                    done.fetch_add(1, Ordering::Relaxed);
                    (line, r)
                }
            })
            .buffered(6)
            .collect()
            .await;
        let (mut entries, mut problems) = (Vec::<Entry>::new(), Vec::new());
        let mut seen: HashMap<String, usize> = HashMap::new();
        for (line, r) in results {
            match r {
                Err(error) => problems.push(Problem { line, error }),
                Ok(list) => {
                    for e in list {
                        match seen.get(&e.name.to_lowercase()) {
                            Some(&i) if e.path.is_some() && entries[i].path.is_none() => entries[i] = e,
                            Some(_) => {}
                            None => {
                                seen.insert(e.name.to_lowercase(), entries.len());
                                entries.push(e);
                            }
                        }
                    }
                }
            }
        }
        entries.sort_by_cached_key(|e| e.name.to_lowercase());
        entries.iter_mut().enumerate().for_each(|(i, e)| e.id = i);
        ScanResult { entries, problems }
    }

    /// Noms de jeux (sans extension, en minuscules) listés par des fichiers DAT.
    pub async fn dat_names(&self, lines: Vec<String>) -> Result<HashSet<String>, String> {
        let mut names = HashSet::new();
        for line in lines {
            let short = percent_decode(line.rsplit(['/', '\\']).next().unwrap_or(&line));
            let fail = |e: String| format!("{short} : {e}");
            let body = if line.starts_with("http://") || line.starts_with("https://") {
                self.get(Url::parse(&line).map_err(|_| fail("adresse invalide".into()))?).await.map_err(fail)?
            } else {
                String::from_utf8_lossy(&std::fs::read(&line).map_err(|_| fail("fichier introuvable".into()))?).into_owned()
            };
            parse_dat(&body, &mut names).map_err(|_| fail("DAT invalide".into()))?;
        }
        if names.is_empty() { Err("aucun jeu trouvé dans ce DAT".into()) } else { Ok(names) }
    }
}

fn parse_dat(body: &str, names: &mut HashSet<String>) -> Result<(), quick_xml::Error> {
    use quick_xml::events::Event;
    let mut r = quick_xml::Reader::from_str(body);
    loop {
        match r.read_event()? {
            Event::Eof => return Ok(()),
            Event::Start(t) | Event::Empty(t) if matches!(t.name().as_ref(), b"game" | b"machine" | b"rom") => {
                if let Some(a) = t.try_get_attribute("name")? {
                    let v = unescape(&String::from_utf8_lossy(&a.value));
                    let n = if t.name().as_ref() == b"rom" { split_ext(&v).0 } else { &v };
                    names.insert(n.to_lowercase());
                }
            }
            _ => {}
        }
    }
}

pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| b.get(i + 1..i + 3)).flatten().and_then(|h| std::str::from_utf8(h).ok());
        match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(v) => {
                out.push(v);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn read_folder(dir: &Path, recursive: bool) -> Result<Vec<Entry>, String> {
    if !dir.is_dir() {
        return Err("dossier introuvable".into());
    }
    std::fs::read_dir(dir).map_err(|_| "dossier illisible")?;
    let depth = if recursive { usize::MAX } else { 1 };
    let files = walkdir::WalkDir::new(dir).min_depth(1).max_depth(depth).follow_links(true).into_iter().flatten();
    Ok(files
        .filter(|f| f.file_type().is_file())
        .filter_map(|f| {
            let name = f.file_name().to_string_lossy().into_owned();
            let size = f.metadata().ok()?.len();
            wanted(&name).then(|| Entry { size, path: Some(f.path().into()), ..parse_name(&name) })
        })
        .collect())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Petit serveur HTTP : `f(numéro, chemin, début demandé)` rend la réponse brute.
    pub async fn serve<F>(f: F) -> String
    where
        F: Fn(usize, &str, Option<u64>) -> (Vec<u8>, bool) + Send + Sync + 'static,
    {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = format!("http://{}", l.local_addr().unwrap());
        let f = Arc::new(f);
        tokio::spawn(async move {
            let mut n = 0;
            while let Ok((mut s, _)) = l.accept().await {
                n += 1;
                let (f, n) = (f.clone(), n);
                tokio::spawn(async move {
                    let (mut req, mut b) = (Vec::new(), [0; 4096]);
                    while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                        match s.read(&mut b).await {
                            Ok(k) if k > 0 => req.extend(&b[..k]),
                            _ => return,
                        }
                    }
                    let req = String::from_utf8_lossy(&req).to_lowercase().replace("bytes ", "bytes=");
                    let raw = req.split(' ').nth(1).unwrap().to_string();
                    let from = req.split("range: bytes=").nth(1).and_then(|r| r.split('-').next()?.parse().ok());
                    let (res, hang) = f(n, &raw, from);
                    let _ = s.write_all(&res).await;
                    let _ = s.flush().await;
                    if hang {
                        tokio::time::sleep(Duration::from_secs(30)).await;
                    }
                });
            }
        });
        addr
    }

    pub fn reply(status: &str, len: usize, body: &[u8]) -> Vec<u8> {
        [format!("HTTP/1.1 {status}\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n").as_bytes(), body].concat()
    }

    pub fn direct() -> Fetcher {
        Fetcher { client: Client::builder().no_proxy().build().unwrap(), ..Fetcher::new() }
    }

    #[tokio::test]
    async fn reads_every_kind() {
        let url = serve(|_, p, _| {
            let body = match p {
                "/metadata/jeux" => r#"{"files":[{"name":"sous/Tiny Rover (USA).zip","source":"original","size":"12","md5":"AB"},{"name":"Paper Lantern (Europe).zip","source":"original","size":"5"},{"name":"x_meta.xml","source":"original"},{"name":"d.zip","source":"derivative"}]}"#,
                "/metadata/vide" => "{}",
                "/nas/" | "/nas" => "<title>Index of /nas</title><a href=\"../\">../</a><a href=\"?C=N\">N</a>\n<a href=\"Blue%20Comet%20%28USA%29.zip\">Blue..&gt;</a>  01-Jan-2026 10:00   640000\n<a href=\"sous/\">sous/</a><a href=\"http://ailleurs.test/x.zip\">x</a>",
                _ => return (reply("404 Not Found", 0, b""), false),
            };
            (reply("200 OK", body.len(), body.as_bytes()), false)
        })
        .await;
        let f = Fetcher { ia: url.clone(), ..direct() };
        let l = f.read("https://archive.org/details/jeux".into(), false).await.unwrap();
        assert_eq!((l.len(), l[0].name.as_str(), l[0].md5.as_str(), l[0].size), (2, "Tiny Rover (USA).zip", "ab", 12));
        assert!(l[0].url.contains("/download/jeux/sous/Tiny%20Rover%20(USA).zip"), "{}", l[0].url);
        assert_eq!(f.read("https://archive.org/download/jeux/sous/".into(), false).await.unwrap().len(), 1);
        assert!(f.read("https://archive.org/download/vide".into(), false).await.is_err());

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Blue Comet (USA).zip"), "abc").unwrap();
        std::fs::create_dir(dir.path().join("d")).unwrap();
        std::fs::write(dir.path().join("d/Z (USA).zip"), "").unwrap();
        let local = dir.path().display().to_string();
        let r = f.scan(vec![format!("{url}/nas"), local.clone(), format!("{url}/absent/")], false, Default::default()).await;
        assert_eq!((r.entries.len(), r.entries[0].size, r.problems.len()), (1, 3, 1));
        assert!(r.entries[0].path.is_some());
        assert_eq!(f.scan(vec![local], true, Default::default()).await.entries.len(), 2);
        let nas = f.read(format!("{url}/nas/"), false).await.unwrap();
        assert_eq!((nas.len(), nas[0].size), (1, 640000));
    }

    #[test]
    fn dat() {
        let mut n = HashSet::new();
        parse_dat(r#"<?xml version="1.0"?><!DOCTYPE datafile><datafile><game name="A &amp; B (USA)"><rom name="A &amp; B (USA).bin" size="1"/></game></datafile>"#, &mut n).unwrap();
        assert_eq!(n, HashSet::from(["a & b (usa)".to_string()]));
    }
}
