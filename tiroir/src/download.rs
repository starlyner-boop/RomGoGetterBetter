//! File de téléchargement : reprise, contrôle MD5, nouveaux essais.

use crate::parse::Entry;
use crate::sources::{http_error, net_error, Fetcher};
use futures_util::StreamExt;
use md5::{Digest, Md5};
use regex::Regex;
use reqwest::{StatusCode, Url};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Status {
    Queued,
    Active,
    Done,
    /// Déjà présent et correct.
    Present,
    Failed,
}

#[derive(Clone, Debug)]
pub struct Job {
    pub id: u64,
    pub name: String,
    pub size: u64,
    pub bytes: u64,
    pub status: Status,
    pub note: String,
    entry: Entry,
    dest: PathBuf,
}

#[derive(Clone, Default)]
pub struct Snapshot {
    /// En cours, puis échecs, puis les derniers terminés.
    pub jobs: Vec<Job>,
    pub queued: usize,
    pub active: usize,
    pub failed: usize,
    pub finished: usize,
    pub total: usize,
    pub bytes: u64,
    pub size: u64,
    pub speed: f64,
    pub paused: bool,
}

impl Snapshot {
    pub fn busy(&self) -> bool {
        self.active > 0 || self.queued > 0
    }
}

struct Inner {
    jobs: Vec<Job>,
    running: HashMap<u64, CancellationToken>,
    next: u64,
    parallel: usize,
    check_md5: bool,
    paused: bool,
    received: u64,
    mark: (Instant, u64),
    speed: f64,
}

pub struct Manager {
    inner: Mutex<Inner>,
    fetch: Fetcher,
    rt: Handle,
    pub stall: Duration,
    pub backoff: Duration,
}

/// `Again` mérite un nouvel essai, `Fatal` non.
enum Fail {
    Again(String),
    Fatal(String),
}
use Fail::*;

/// Rend un nom valable sous Windows, sans chemin.
pub fn safe_name(name: &str) -> String {
    static BAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[<>:"/\\|?*\x00-\x1f]"#).unwrap());
    static RESERVED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(con|prn|aux|nul|com[0-9]|lpt[0-9])(\.|$)").unwrap());
    let n = BAD.replace_all(name, "_");
    let n = n.trim_end_matches(['.', ' ']);
    if n.is_empty() || RESERVED.is_match(n) { format!("_{n}") } else { n.into() }
}

/// Fichiers déjà dans le dossier, avec la bonne taille.
pub fn present(entries: &[Entry], dir: &str) -> HashSet<usize> {
    let mut sizes = HashMap::new();
    if !dir.is_empty() {
        for f in fs::read_dir(dir).into_iter().flatten().flatten() {
            if let Ok(m) = f.metadata() {
                if m.is_file() {
                    sizes.insert(f.file_name().to_string_lossy().to_lowercase(), m.len());
                }
            }
        }
    }
    let here = |e: &&Entry| sizes.get(&safe_name(&e.name).to_lowercase()).is_some_and(|n| e.size == 0 || *n == e.size);
    entries.iter().filter(here).map(|e| e.id).collect()
}

/// Calcule le MD5 d'un fichier en laissant la main pour pouvoir annuler.
async fn hash_file(p: &Path) -> std::io::Result<(Md5, u64)> {
    let (mut f, mut h, mut total) = (File::open(p)?, Md5::new(), 0);
    let mut buf = vec![0; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            return Ok((h, total));
        }
        h.update(&buf[..n]);
        total += n as u64;
        tokio::task::yield_now().await;
    }
}

fn hex(h: Md5) -> String {
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn disk(_: std::io::Error) -> Fail {
    Fatal("écriture impossible (disque plein ou dossier protégé ?)".into())
}

impl Manager {
    pub fn new(fetch: Fetcher, rt: Handle) -> Self {
        let inner = Inner {
            jobs: vec![],
            running: HashMap::new(),
            next: 0,
            parallel: 3,
            check_md5: true,
            paused: false,
            received: 0,
            mark: (Instant::now(), 0),
            speed: 0.0,
        };
        Manager { inner: Mutex::new(inner), fetch, rt, stall: Duration::from_secs(60), backoff: Duration::from_secs(3) }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap()
    }

    fn edit(&self, id: u64, f: impl FnOnce(&mut Job)) {
        if let Some(j) = self.lock().jobs.iter_mut().find(|j| j.id == id) {
            f(j);
        }
    }

    pub fn configure(self: &Arc<Self>, parallel: usize, check_md5: bool) {
        let mut g = self.lock();
        (g.parallel, g.check_md5) = (parallel, check_md5);
        self.schedule(&mut g);
    }

    /// Met des fichiers en file et rend le nombre réellement ajouté.
    pub fn add(self: &Arc<Self>, entries: Vec<Entry>, dir: &Path) -> usize {
        let mut g = self.lock();
        let waiting = |j: &&Job| matches!(j.status, Status::Queued | Status::Active);
        // Un nouveau lot repart d'un compteur propre si le précédent est fini.
        if g.running.is_empty() && !g.jobs.iter().any(|j| waiting(&j)) {
            g.jobs.clear();
        }
        let key = |p: &Path| p.to_string_lossy().to_lowercase();
        let mut pending: HashSet<String> = g.jobs.iter().filter(waiting).map(|j| key(&j.dest)).collect();
        let mut added = 0;
        for entry in entries {
            let dest = dir.join(safe_name(&entry.name));
            if !pending.insert(key(&dest)) {
                continue;
            }
            g.next += 1;
            let id = g.next;
            g.jobs.push(Job { id, name: entry.name.clone(), size: entry.size, bytes: 0, status: Status::Queued, note: String::new(), entry, dest });
            added += 1;
        }
        g.paused = false;
        self.schedule(&mut g);
        added
    }

    fn schedule(self: &Arc<Self>, g: &mut Inner) {
        while !g.paused && g.running.len() < g.parallel {
            let running = &g.running;
            let Some(j) = g.jobs.iter_mut().find(|j| j.status == Status::Queued && !running.contains_key(&j.id)) else { return };
            (j.status, j.bytes) = (Status::Active, 0);
            j.note.clear();
            let (job, check) = (j.clone(), g.check_md5);
            let token = CancellationToken::new();
            g.running.insert(job.id, token.clone());
            let me = self.clone();
            self.rt.spawn(async move {
                let result = token.run_until_cancelled(me.process(&job, check)).await;
                let mut g = me.lock();
                g.running.remove(&job.id);
                if let Some(j) = g.jobs.iter_mut().find(|j| j.id == job.id) {
                    (j.status, j.note) = match result {
                        None => (Status::Queued, String::new()), // pause : le .part est gardé
                        Some(Ok(s)) => (s, String::new()),
                        Some(Err(e)) => (Status::Failed, e),
                    };
                }
                me.schedule(&mut g);
            });
        }
    }

    pub fn pause(&self) {
        let mut g = self.lock();
        g.paused = true;
        g.running.values().for_each(|t| t.cancel());
    }

    pub fn resume(self: &Arc<Self>) {
        let mut g = self.lock();
        g.paused = false;
        self.schedule(&mut g);
    }

    /// Vide la file. Les fichiers partiels permettent de reprendre plus tard.
    pub fn cancel(&self) {
        let mut g = self.lock();
        g.jobs.retain(|j| !matches!(j.status, Status::Queued | Status::Active));
        g.running.values().for_each(|t| t.cancel());
        g.paused = false;
    }

    /// Oublie ce qui est terminé.
    pub fn clear(&self) {
        self.lock().jobs.retain(|j| matches!(j.status, Status::Queued | Status::Active));
    }

    pub fn retry(self: &Arc<Self>) {
        let mut g = self.lock();
        g.jobs.iter_mut().filter(|j| j.status == Status::Failed).for_each(|j| j.status = Status::Queued);
        g.paused = false;
        self.schedule(&mut g);
    }

    pub fn snapshot(&self) -> Snapshot {
        let mut g = self.lock();
        let dt = g.mark.0.elapsed().as_secs_f64();
        if dt >= 0.4 {
            let now = (g.received - g.mark.1) as f64 / dt;
            g.speed = if g.running.is_empty() { 0.0 } else { g.speed * 0.7 + now * 0.3 };
            g.mark = (Instant::now(), g.received);
        }
        let mut s = Snapshot { total: g.jobs.len(), speed: g.speed, paused: g.paused, ..Default::default() };
        let (mut failed, mut recent) = (vec![], vec![]);
        for j in &g.jobs {
            s.size += j.size;
            match j.status {
                Status::Queued => s.queued += 1,
                Status::Active => {
                    s.active += 1;
                    s.bytes += j.bytes;
                    s.jobs.push(j.clone());
                }
                Status::Failed => {
                    s.failed += 1;
                    s.bytes += j.size;
                    failed.push(j.clone());
                }
                _ => {
                    s.finished += 1;
                    s.bytes += j.size;
                    recent.push(j);
                }
            }
        }
        s.jobs.extend(failed);
        s.jobs.extend(recent.into_iter().rev().take(50).cloned());
        s
    }

    async fn process(&self, j: &Job, check: bool) -> Result<Status, String> {
        let want = if check { j.entry.md5.as_str() } else { "" };
        fs::create_dir_all(j.dest.parent().unwrap()).map_err(|_| "impossible de créer le dossier de destination")?;
        if self.already_there(j, want).await {
            return Ok(Status::Present);
        }
        let mut last = String::new();
        for attempt in 0..4u32 {
            if attempt > 0 {
                let note = format!("nouvel essai ({attempt}/3) : {last}");
                self.edit(j.id, |j| j.note = note);
                tokio::time::sleep(self.backoff * attempt).await;
            }
            match self.transfer(j, want).await {
                Ok(()) => return Ok(Status::Done),
                Err(Fatal(e)) => return Err(e),
                Err(Again(e)) => last = e,
            }
        }
        Err(last)
    }

    async fn already_there(&self, j: &Job, want: &str) -> bool {
        let Ok(info) = fs::metadata(&j.dest) else { return false };
        if let Some(src) = &j.entry.path {
            if matches!((fs::canonicalize(src), fs::canonicalize(&j.dest)), (Ok(a), Ok(b)) if a == b) {
                return true;
            }
        }
        if j.size > 0 && info.len() != j.size {
            return false;
        }
        if want.is_empty() {
            return true;
        }
        self.edit(j.id, |j| j.note = "déjà présent, vérification".into());
        hash_file(&j.dest).await.is_ok_and(|(h, _)| hex(h) == want)
    }

    fn received(&self, id: u64, n: u64) {
        let mut g = self.lock();
        g.received += n;
        if let Some(j) = g.jobs.iter_mut().find(|j| j.id == id) {
            j.bytes += n;
        }
    }

    /// Reçoit dans un `.part`, contrôle, puis met en place. Un fichier existant
    /// n'est remplacé qu'une fois le nouveau complet et correct.
    async fn transfer(&self, j: &Job, want: &str) -> Result<(), Fail> {
        let part = PathBuf::from(format!("{}.part", j.dest.display()));
        let mut size = j.size;
        let (mut hash, mut offset) = (Md5::new(), 0);
        if let Some(src) = &j.entry.path {
            let mut input = File::open(src).map_err(|_| Fatal("fichier source introuvable".into()))?;
            let mut out = File::create(&part).map_err(disk)?;
            let mut buf = vec![0; 1 << 20];
            self.edit(j.id, |j| (j.bytes, j.note) = (0, String::new()));
            loop {
                let n = input.read(&mut buf).map_err(|_| Again("lecture du fichier source impossible".into()))?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n]).map_err(disk)?;
                self.received(j.id, n as u64);
                tokio::task::yield_now().await;
            }
        } else {
            if fs::metadata(&part).is_ok_and(|m| size == 0 || m.len() <= size) {
                (hash, offset) = hash_file(&part).await.map_err(disk)?;
            }
            if offset == 0 || offset != size {
                self.fetch_into(j, &part, &mut hash, &mut offset, &mut size).await?;
            }
        }
        let got = fs::metadata(&part).map_err(disk)?.len();
        if size > 0 && got != size {
            if got > size {
                let _ = fs::remove_file(&part);
            }
            return Err(Again("fichier reçu incomplet".into()));
        }
        if j.entry.path.is_none() && !want.is_empty() && hex(hash) != want {
            let _ = fs::remove_file(&part);
            return Err(Again("fichier reçu abîmé (contrôle MD5 différent)".into()));
        }
        fs::rename(&part, &j.dest).map_err(|_| Fatal("impossible de finaliser le fichier (est-il ouvert ailleurs ?)".into()))?;
        self.edit(j.id, |j| j.size = got);
        Ok(())
    }

    async fn fetch_into(&self, j: &Job, part: &Path, hash: &mut Md5, offset: &mut u64, size: &mut u64) -> Result<(), Fail> {
        let url = Url::parse(&j.entry.url).map_err(|_| Fatal("adresse invalide".into()))?;
        let mut req = self.fetch.request(url);
        if *offset > 0 {
            req = req.header("Range", format!("bytes={offset}-"));
        }
        let stalled = |_| Again("le téléchargement n'avançait plus".into());
        let res = tokio::time::timeout(self.stall, req.send()).await.map_err(stalled)?.map_err(|e| Again(net_error(e)))?;
        match res.status() {
            StatusCode::PARTIAL_CONTENT => {}
            StatusCode::OK => (*hash, *offset) = (Md5::new(), 0), // reprise non gérée : on recommence
            StatusCode::RANGE_NOT_SATISFIABLE => {
                let _ = fs::remove_file(part);
                return Err(Again("reprise impossible, téléchargement recommencé".into()));
            }
            c if c.is_server_error() || c == StatusCode::TOO_MANY_REQUESTS => return Err(Again(http_error(c))),
            c => return Err(Fatal(http_error(c))),
        }
        if *size == 0 {
            *size = res.content_length().map_or(0, |n| n + *offset);
        }
        let (at, total) = (*offset, *size);
        self.edit(j.id, |j| (j.bytes, j.size, j.note) = (at, total, String::new()));
        let mut out = if at > 0 { File::options().append(true).open(part) } else { File::create(part) }.map_err(disk)?;
        let mut body = res.bytes_stream();
        while let Some(chunk) = tokio::time::timeout(self.stall, body.next()).await.map_err(stalled)? {
            let chunk = chunk.map_err(|e| Again(net_error(e)))?;
            out.write_all(&chunk).map_err(disk)?;
            hash.update(&chunk);
            self.received(j.id, chunk.len() as u64);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::parse_name;
    use crate::sources::tests::{direct, reply, serve};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn data() -> Vec<u8> {
        b"0123456789abcdef".repeat(40000)
    }

    fn manager() -> Arc<Manager> {
        let mut m = Manager::new(direct(), Handle::current());
        (m.stall, m.backoff) = (Duration::from_millis(300), Duration::from_millis(1));
        Arc::new(m)
    }

    fn entry(url: &str, name: &str) -> Entry {
        let mut h = Md5::new();
        h.update(data());
        Entry { size: data().len() as u64, md5: hex(h), url: format!("{url}/{name}"), ..parse_name(name) }
    }

    async fn wait(m: &Arc<Manager>) -> Snapshot {
        for _ in 0..500 {
            let s = m.snapshot();
            if s.active == 0 && (s.queued == 0 || s.paused) && m.lock().running.is_empty() {
                return s;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("file bloquée");
    }

    fn ok(from: Option<u64>) -> Vec<u8> {
        let d = data();
        let at = from.unwrap_or(0) as usize;
        reply(if at > 0 { "206 Partial Content" } else { "200 OK" }, d.len() - at, &d[at..])
    }

    fn check(dir: &Path, name: &str) {
        assert!(fs::read(dir.join(name)).unwrap() == data(), "contenu");
        assert!(!dir.join(format!("{name}.part")).exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn downloads_then_skips() {
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        let url = serve(move |_, _, r| { h.fetch_add(1, Ordering::SeqCst); (ok(r), false) }).await;
        let (m, d) = (manager(), tempfile::tempdir().unwrap());
        assert_eq!(m.add(vec![entry(&url, "a.zip"), entry(&url, "b.zip"), entry(&url, "a.zip")], d.path()), 2);
        let s = wait(&m).await;
        assert_eq!((s.finished, s.bytes), (2, s.size));
        check(d.path(), "a.zip");
        m.add(vec![entry(&url, "a.zip")], d.path());
        let s = wait(&m).await;
        assert_eq!((s.total, s.jobs[0].status, hits.load(Ordering::SeqCst)), (1, Status::Present, 2));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn resumes_after_cut_and_stall() {
        for hang in [false, true] {
            let resumed = Arc::new(AtomicUsize::new(0));
            let seen = resumed.clone();
            let url = serve(move |n, _, r| {
                if n == 1 {
                    return (reply("200 OK", data().len(), &data()[..100_000]), hang);
                }
                seen.store(r.unwrap_or(0) as usize, Ordering::SeqCst);
                (ok(r), false)
            })
            .await;
            let (m, d) = (manager(), tempfile::tempdir().unwrap());
            m.add(vec![entry(&url, "a.zip")], d.path());
            assert_eq!(wait(&m).await.finished, 1);
            assert!(resumed.load(Ordering::SeqCst) > 0, "pas de reprise");
            check(d.path(), "a.zip");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn corrupt_keeps_old_file() {
        let url = serve(|_, _, _| (reply("200 OK", data().len(), &vec![b'x'; data().len()]), false)).await;
        let (m, d) = (manager(), tempfile::tempdir().unwrap());
        fs::write(d.path().join("a.zip"), "ancien").unwrap();
        m.add(vec![entry(&url, "a.zip")], d.path());
        let s = wait(&m).await;
        assert!(s.failed == 1 && s.jobs[0].note.contains("abîmé"));
        assert_eq!(fs::read(d.path().join("a.zip")).unwrap(), b"ancien");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn forbidden_then_retry() {
        let url = serve(|n, _, r| if n == 1 { (reply("403 Forbidden", 0, b""), false) } else { (ok(r), false) }).await;
        let (m, d) = (manager(), tempfile::tempdir().unwrap());
        m.add(vec![entry(&url, "a.zip")], d.path());
        let s = wait(&m).await;
        assert_eq!((s.failed, s.jobs[0].note.as_str()), (1, "accès réservé par le site"));
        m.retry();
        assert_eq!(wait(&m).await.finished, 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pause_resume_cancel() {
        let url = serve(|_, _, r| if r.is_none() { (reply("200 OK", data().len(), &data()[..300_000]), true) } else { (ok(r), false) }).await;
        let mut m = Manager::new(direct(), Handle::current());
        m.stall = Duration::from_secs(20);
        let (m, d) = (Arc::new(m), tempfile::tempdir().unwrap());
        m.add(vec![entry(&url, "a.zip")], d.path());
        while m.snapshot().bytes < 200_000 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        m.pause();
        let s = wait(&m).await;
        assert_eq!((s.paused, s.queued), (true, 1));
        m.resume();
        assert_eq!(wait(&m).await.finished, 1);
        check(d.path(), "a.zip");
        m.pause();
        m.lock().jobs[0].status = Status::Queued;
        m.cancel();
        assert_eq!(m.snapshot().total, 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn copies_local_and_detects_present() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        fs::write(a.path().join("a.zip"), data()).unwrap();
        let e = Entry { size: data().len() as u64, path: Some(a.path().join("a.zip")), ..parse_name("a.zip") };
        let m = manager();
        m.add(vec![e.clone()], b.path());
        assert_eq!(wait(&m).await.finished, 1);
        check(b.path(), "a.zip");
        assert_eq!(present(&[e.clone()], b.path().to_str().unwrap()).len(), 1);
        m.add(vec![e], a.path()); // source et destination identiques
        assert_eq!(wait(&m).await.jobs[0].status, Status::Present);
        check(a.path(), "a.zip");
    }

    /// `cargo test online -- --ignored` : petit fichier Creative Commons.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn online() {
        let f = Fetcher::new();
        let r = f.scan(vec!["https://archive.org/details/thingiverse-278131".into()], false, Default::default()).await;
        assert_eq!((r.entries.len(), r.problems.len()), (1, 0));
        let (m, d) = (Arc::new(Manager::new(f, Handle::current())), tempfile::tempdir().unwrap());
        m.add(r.entries, d.path());
        while m.snapshot().busy() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let s = m.snapshot();
        assert_eq!((s.finished, s.failed), (1, 0), "{:?}", s.jobs);
    }

    #[test]
    fn names() {
        for (a, b) in [("../../x.zip", ".._.._x.zip"), ("a:b?.zip", "a_b_.zip"), ("con.zip", "_con.zip"), ("a. ", "a"), ("", "_")] {
            assert_eq!(safe_name(a), b);
        }
    }
}
