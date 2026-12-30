//! Fenêtre de l'application.

use crate::download::{present, Manager, Snapshot, Status};
use crate::parse::{pick_best, Entry};
use crate::sources::{Fetcher, Problem, ScanResult};
use crate::store::{lines, Kind, Prefs, Store};
use crate::theme::{self, palette};
use eframe::egui::{self, Align, Button, Color32, CornerRadius, Frame, Key, Layout, Margin, Modal, RichText, ScrollArea, Sense, Stroke, TextEdit, ViewportCommand};
use egui_extras::{Column, TableBuilder};
use std::cmp::Ordering as Cmp;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

const LANGS: &[(&str, &str)] =
    &[("Fr", "Français"), ("En", "Anglais"), ("Es", "Espagnol"), ("De", "Allemand"), ("It", "Italien"), ("Pt", "Portugais"), ("Ja", "Japonais")];
const ROW: f32 = 32.0;

/// Liste lue pour un groupe.
struct List {
    entries: Vec<Entry>,
    problems: Vec<Problem>,
    sources: usize,
    regions: Vec<(String, usize)>,
    checked: HashSet<usize>,
    best: HashSet<usize>,
    present: HashSet<usize>,
    dat: Option<(String, HashSet<String>)>,
}

struct Reading {
    group: String,
    total: usize,
    done: Arc<AtomicUsize>,
    task: tokio::task::AbortHandle,
}

enum Event {
    Scanned(String, usize, ScanResult),
    Dat(String, String, Result<HashSet<String>, String>),
    Folder(Target, PathBuf),
}

#[derive(Clone)]
enum Target {
    /// Destination d'un groupe ; `true` : lancer ensuite le téléchargement.
    Dest(String, bool),
    EditDest,
    EditSource,
    General,
}

struct Edit {
    kind: Kind,
    old: String,
    name: String,
    text: String,
    prefs: Prefs,
    error: String,
    focus: bool,
    /// Revenir aux réglages après fermeture.
    back: bool,
}

enum Dialog {
    Edit(Edit),
    Settings { draft: crate::store::Settings, access: String, secret: String, error: String },
    Delete(Kind, String),
    Quit,
}

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Name,
    Region,
    Size,
}

/// Action choisie dans un menu, appliquée après le dessin.
enum Act {
    Select(String),
    Scan(String),
    Edit(Kind, String),
    Duplicate(String),
    Delete(String),
    PickDest(String, bool),
    OpenDest(String),
    Download,
}

pub struct App {
    store: Store,
    rt: tokio::runtime::Runtime,
    fetch: Fetcher,
    manager: Arc<Manager>,
    tx: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,
    current: String,
    lists: HashMap<String, List>,
    view: Vec<usize>,
    dirty: bool,
    search: String,
    region: String,
    only: bool,
    sort: (Sort, bool),
    anchor: Option<usize>,
    reading: Option<Reading>,
    dialog: Option<Dialog>,
    toast: Option<(String, Instant)>,
    queue: Snapshot,
    details: bool,
    free: Option<u64>,
    dest_ok: bool,
    dest_checked: Option<(String, Instant)>,
    quitting: bool,
}

fn plural(n: usize, one: &str) -> String {
    format!("{} {one}{}", number(n), if n > 1 { "s" } else { "" })
}

fn number(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('\u{a0}');
        }
        out.push(c);
    }
    out
}

fn bytes(n: u64) -> String {
    let (mut v, mut i) = (n as f64, 0);
    while v >= 1000.0 && i < 4 {
        v /= 1024.0;
        i += 1;
    }
    let digits = if i < 2 { 0 } else { 1 };
    format!("{v:.digits$} {}", ["o", "Ko", "Mo", "Go", "To"][i]).replace('.', ",")
}

fn duration(s: f64) -> String {
    match s as u64 {
        0..60 => "moins d'une minute".into(),
        s @ 60..3600 => format!("{} min", s.div_ceil(60)),
        s => format!("{} h {:02}", s / 3600, s % 3600 / 60),
    }
}

fn fold(s: &str) -> String {
    s.nfd().filter(|c| !is_combining_mark(*c)).collect::<String>().to_lowercase()
}

/// Mots simples, `*` et `?`, ou expression régulière entre barres obliques.
fn matcher(q: &str) -> Box<dyn Fn(&str) -> bool> {
    let q = q.trim();
    let rx = |p: &str| regex::RegexBuilder::new(p).case_insensitive(true).build();
    if q.len() > 2 && q.starts_with('/') && q.ends_with('/') {
        return match rx(&q[1..q.len() - 1]) {
            Ok(r) => Box::new(move |s| r.is_match(s)),
            Err(_) => Box::new(|_| false),
        };
    }
    if q.contains(['*', '?']) {
        if let Ok(r) = rx(&regex::escape(q).replace(r"\*", ".*").replace(r"\?", ".")) {
            return Box::new(move |s| r.is_match(s));
        }
    }
    let words: Vec<String> = fold(q).split_whitespace().map(Into::into).collect();
    Box::new(move |s| words.is_empty() || { let s = fold(s); words.iter().all(|w| s.contains(w)) })
}

fn lang_name(code: &str) -> &str {
    LANGS.iter().find(|(c, _)| *c == code).map_or(code, |(_, n)| n)
}

/// Le clic droit d'un champ de texte propose copier et coller.
fn text_menu(r: &egui::Response) {
    r.context_menu(|ui| {
        for (label, cmd) in [("Couper", ViewportCommand::RequestCut), ("Copier", ViewportCommand::RequestCopy), ("Coller", ViewportCommand::RequestPaste)] {
            if ui.button(label).clicked() {
                r.request_focus();
                ui.ctx().send_viewport_cmd(cmd);
                ui.close_menu();
            }
        }
    });
}

fn primary(ui: &egui::Ui, text: impl Into<String>) -> Button<'static> {
    let p = palette(ui.ctx());
    Button::new(RichText::new(text).color(p.on_accent).family(theme::bold())).fill(p.accent).stroke(Stroke::NONE)
}

fn soft(ui: &egui::Ui, text: impl Into<String>) -> RichText {
    RichText::new(text).color(palette(ui.ctx()).soft)
}

fn right(ui: &mut egui::Ui, f: impl FnOnce(&mut egui::Ui)) {
    ui.with_layout(Layout::right_to_left(Align::Center), f);
}

fn lang_combo(ui: &mut egui::Ui, id: &str, value: &mut String) {
    egui::ComboBox::from_id_salt(id).selected_text(lang_name(value).to_string()).show_ui(ui, |ui| {
        for (code, name) in LANGS {
            ui.selectable_value(value, code.to_string(), *name);
        }
    });
}

impl App {
    pub fn new(ctx: &egui::Context, store: Store) -> Self {
        theme::setup(ctx);
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().expect("tokio");
        let fetch = Fetcher::new();
        *fetch.auth.write().unwrap() = store.auth();
        let manager = Arc::new(Manager::new(fetch.clone(), rt.handle().clone()));
        manager.configure(store.settings.parallel, store.settings.check_md5);
        let (tx, rx) = mpsc::channel();
        let current = Some(store.settings.group.clone())
            .filter(|g| store.groups.contains_key(g))
            .or_else(|| store.groups.keys().next().cloned())
            .unwrap_or_default();
        App {
            store, rt, fetch, manager, tx, rx, current,
            lists: HashMap::new(),
            view: vec![],
            dirty: true,
            search: String::new(),
            region: String::new(),
            only: false,
            sort: (Sort::Name, true),
            anchor: None,
            reading: None,
            dialog: None,
            toast: None,
            queue: Snapshot::default(),
            details: false,
            free: None,
            dest_ok: false,
            dest_checked: None,
            quitting: false,
        }
    }

    fn say(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    fn report(&mut self, r: Result<(), String>) {
        if let Err(e) = r {
            self.say(e);
        }
    }

    // ── Actions ─────────────────────────────────────────────────────────────

    fn select(&mut self, name: &str) {
        if self.current != name {
            self.current = name.into();
            self.store.settings.group = name.into();
            self.region.clear();
            self.only = false;
            self.dirty = true;
            self.dest_checked = None;
            let r = self.store.save_settings();
            self.report(r);
        }
    }

    fn scan(&mut self, ctx: &egui::Context, name: &str) {
        if let Some(r) = &self.reading {
            let msg = format!("Lecture de « {} » en cours.", r.group);
            return self.say(msg);
        }
        self.select(name);
        let sources = lines(&self.store.groups[name]);
        let (total, group, done) = (sources.len(), name.to_string(), Arc::new(AtomicUsize::new(0)));
        let (fetch, recursive, tx, ctx, count) = (self.fetch.clone(), self.store.recursive(name), self.tx.clone(), ctx.clone(), done.clone());
        let task = self.rt.spawn(async move {
            let r = fetch.scan(sources, recursive, count).await;
            let _ = tx.send(Event::Scanned(group, total, r));
            ctx.request_repaint();
        });
        self.reading = Some(Reading { group: name.into(), total, done, task: task.abort_handle() });
    }

    fn recompute(&mut self, name: &str) {
        let (lang, dest, strict) = (self.store.lang(name), self.store.dest(name), self.store.settings.strict);
        if let Some(l) = self.lists.get_mut(name) {
            l.best = pick_best(&l.entries, &lang, strict);
            l.present = present(&l.entries, &dest);
        }
        self.dirty = true;
        self.dest_checked = None;
    }

    fn recompute_all(&mut self) {
        for name in self.lists.keys().cloned().collect::<Vec<_>>() {
            self.recompute(&name);
        }
    }

    fn pick_folder(&self, ctx: &egui::Context, target: Target, start: &str) {
        let (tx, ctx, start) = (self.tx.clone(), ctx.clone(), start.to_string());
        std::thread::spawn(move || {
            let mut d = rfd::FileDialog::new().set_title("Choisir un dossier");
            if Path::new(&start).is_dir() {
                d = d.set_directory(start);
            }
            if let Some(p) = d.pick_folder() {
                let _ = tx.send(Event::Folder(target, p));
                ctx.request_repaint();
            }
        });
    }

    fn load_dat(&mut self, ctx: &egui::Context, name: &str) {
        let (fetch, tx, ctx) = (self.fetch.clone(), self.tx.clone(), ctx.clone());
        let (group, dat, sources) = (self.current.clone(), name.to_string(), lines(&self.store.dats[name]));
        self.say("Lecture de la liste DAT…");
        self.rt.spawn(async move {
            let r = fetch.dat_names(sources).await;
            let _ = tx.send(Event::Dat(group, dat, r));
            ctx.request_repaint();
        });
    }

    fn download(&mut self, ctx: &egui::Context) {
        let (name, dest) = (self.current.clone(), self.store.dest(&self.current));
        if !Path::new(&dest).is_dir() {
            return self.pick_folder(ctx, Target::Dest(name, true), "");
        }
        let Some(l) = self.lists.get(&name) else { return };
        let todo: Vec<Entry> = l.entries.iter().filter(|e| l.checked.contains(&e.id) && !l.present.contains(&e.id)).cloned().collect();
        if self.manager.add(todo, Path::new(&dest)) == 0 {
            self.say("Ces fichiers sont déjà dans la file.");
        }
    }

    fn open_edit(&mut self, kind: Kind, old: &str, back: bool) {
        self.dialog = Some(Dialog::Edit(Edit {
            kind,
            old: old.into(),
            name: old.into(),
            text: self.store.table(kind).get(old).cloned().unwrap_or_default(),
            prefs: self.store.prefs(old),
            error: String::new(),
            focus: old.is_empty(),
            back,
        }));
    }

    fn open_settings(&mut self) {
        self.dialog = Some(Dialog::Settings { draft: self.store.settings.clone(), access: String::new(), secret: String::new(), error: String::new() });
    }

    fn act(&mut self, ctx: &egui::Context, a: Act) {
        match a {
            Act::Select(n) => self.select(&n),
            Act::Scan(n) => self.scan(ctx, &n),
            Act::Edit(k, n) => self.open_edit(k, &n, false),
            Act::Delete(n) => self.dialog = Some(Dialog::Delete(Kind::Group, n)),
            Act::PickDest(n, go) => {
                let start = self.store.dest(&n);
                self.pick_folder(ctx, Target::Dest(n, go), &start);
            }
            Act::OpenDest(n) => {
                let d = self.store.dest(&n);
                if !Path::new(&d).is_dir() {
                    self.say("Ce dossier n'existe pas encore.");
                } else if open::that_detached(d).is_err() {
                    self.say("Impossible d'ouvrir ce dossier.");
                }
            }
            Act::Duplicate(n) => {
                let copy = (1..).map(|i| if i == 1 { format!("{n} (copie)") } else { format!("{n} (copie {i})") });
                let copy = copy.into_iter().find(|c| !self.store.groups.contains_key(c)).unwrap();
                let (text, prefs) = (self.store.groups[&n].clone(), self.store.prefs(&n));
                match self.store.save(Kind::Group, "", &copy, &text, prefs) {
                    Ok(()) => self.select(&copy),
                    Err(e) => self.say(e),
                }
            }
            Act::Download => self.download(ctx),
        }
    }

    fn save_edit(&mut self, e: &Edit) -> Result<(), String> {
        let same = self.store.table(e.kind).get(&e.old).is_some_and(|t| lines(t) == lines(&e.text))
            && self.store.recursive(&e.old) == e.prefs.recursive.unwrap_or(self.store.settings.recursive);
        self.store.save(e.kind, &e.old, &e.name, &e.text, e.prefs.clone())?;
        if e.kind == Kind::Group {
            let name = e.name.trim().to_string();
            // La liste déjà lue reste valable si les sources n'ont pas changé.
            if let Some(l) = self.lists.remove(&e.old).filter(|_| same) {
                self.lists.insert(name.clone(), l);
            }
            if let Some(r) = self.reading.take_if(|r| r.group == e.old) {
                r.task.abort();
            }
            self.select(&name);
            self.recompute(&name);
        }
        Ok(())
    }

    fn events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                Event::Scanned(name, sources, r) => {
                    if self.reading.take_if(|x| x.group == name).is_none() {
                        continue; // lecture annulée entre-temps
                    }
                    let mut count: HashMap<&str, usize> = HashMap::new();
                    r.entries.iter().flat_map(|e| &e.regions).for_each(|x| *count.entry(x).or_default() += 1);
                    let mut regions: Vec<_> = count.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
                    regions.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
                    let old = self.lists.remove(&name);
                    let kept: HashSet<&str> = old.iter().flat_map(|l| l.checked.iter().map(|i| l.entries[*i].name.as_str())).collect();
                    let checked = r.entries.iter().filter(|e| kept.contains(e.name.as_str())).map(|e| e.id).collect();
                    let dat = old.as_ref().and_then(|l| l.dat.clone());
                    let list = List { entries: r.entries, problems: r.problems, sources, regions, checked, best: HashSet::new(), present: HashSet::new(), dat };
                    self.lists.insert(name.clone(), list);
                    self.recompute(&name);
                }
                Event::Dat(group, dat, r) => match (r, self.lists.get_mut(&group)) {
                    (Ok(names), Some(l)) => {
                        l.dat = Some((dat, names));
                        (self.dirty, self.toast) = (true, None);
                    }
                    (Err(e), _) => self.say(e),
                    _ => {}
                },
                Event::Folder(target, p) => {
                    let p = p.display().to_string();
                    match (target, &mut self.dialog) {
                        (Target::EditDest, Some(Dialog::Edit(e))) => e.prefs.dest = Some(p),
                        (Target::EditSource, Some(Dialog::Edit(e))) => {
                            let mut l = lines(&e.text);
                            l.push(p);
                            e.text = l.join("\n");
                        }
                        (Target::General, Some(Dialog::Settings { draft, .. })) => draft.dest = p,
                        (Target::Dest(name, go), _) => {
                            let mut prefs = self.store.prefs(&name);
                            let r = if prefs.dest.is_some() || Path::new(&self.store.settings.dest).is_dir() {
                                prefs.dest = Some(p);
                                self.store.set_prefs(&name, prefs)
                            } else {
                                // Première destination valable : elle sert à tous les groupes.
                                self.store.settings.dest = p;
                                self.store.save_settings()
                            };
                            self.report(r);
                            self.recompute_all();
                            if go && self.current == name {
                                self.download(ctx);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        let before = self.queue.finished;
        self.queue = self.manager.snapshot();
        if self.queue.finished != before {
            self.recompute_all();
        }
        if self.queue.active > 0 || self.reading.is_some() {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        // État du dossier de destination, relu de temps en temps.
        let dest = self.store.dest(&self.current);
        if !self.dest_checked.as_ref().is_some_and(|(d, t)| *d == dest && t.elapsed() < Duration::from_secs(3)) {
            self.dest_ok = Path::new(&dest).is_dir();
            self.free = self.dest_ok.then(|| fs4::available_space(&dest).ok()).flatten();
            self.dest_checked = Some((dest, Instant::now()));
        }
    }

    fn refresh_view(&mut self) {
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        self.anchor = None;
        self.view.clear();
        let Some(l) = self.lists.get(&self.current) else { return };
        let (prefs, matches) = (self.store.prefs(&self.current), matcher(&self.search));
        let keep = |e: &&Entry| {
            (!self.only || l.checked.contains(&e.id))
                && (!prefs.best || l.best.contains(&e.id))
                && (!prefs.hide_unwanted || !e.unwanted)
                && (self.region.is_empty() || e.regions.contains(&self.region))
                && l.dat.as_ref().is_none_or(|(_, names)| names.contains(&crate::parse::split_ext(&e.name).0.to_lowercase()))
                && matches(&e.name)
        };
        self.view = l.entries.iter().filter(keep).map(|e| e.id).collect();
        let (by, up) = self.sort;
        self.view.sort_by(|a, b| {
            let (x, y) = (&l.entries[*a], &l.entries[*b]);
            let o = match by {
                Sort::Name => a.cmp(b),
                Sort::Region => x.regions.cmp(&y.regions),
                Sort::Size => x.size.cmp(&y.size),
            };
            (if up { o } else { o.reverse() }).then(if o == Cmp::Equal { a.cmp(b) } else { Cmp::Equal })
        });
    }

    // ── Dessin ──────────────────────────────────────────────────────────────

    pub fn ui(&mut self, ctx: &egui::Context) {
        self.events(ctx);
        self.refresh_view();
        let mut acts = vec![];
        self.sidebar(ctx, &mut acts);
        self.footer(ctx, &mut acts);
        self.downloads(ctx);
        self.page(ctx, &mut acts);
        self.dialogs(ctx);
        self.toast(ctx);
        acts.into_iter().for_each(|a| self.act(ctx, a));
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting && self.queue.active > 0 {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.dialog = Some(Dialog::Quit);
        }
    }

    fn sidebar(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        let p = palette(ctx);
        let frame = Frame::new().fill(p.side).inner_margin(Margin::symmetric(10, 12));
        egui::SidePanel::left("groupes").frame(frame).default_width(232.0).width_range(170.0..=380.0).show(ctx, |ui| {
            egui::TopBottomPanel::bottom("bas-groupes").frame(Frame::new().inner_margin(Margin { top: 8, ..Margin::ZERO })).show_separator_line(false).show_inside(ui, |ui| {
                let w = ui.available_width();
                if ui.add_sized([w, 32.0], Button::new("Nouveau groupe")).clicked() {
                    acts.push(Act::Edit(Kind::Group, String::new()));
                }
                if ui.add_sized([w, 32.0], Button::new("Réglages").frame(false)).clicked() {
                    self.open_settings();
                }
            });
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                let mut names: Vec<_> = self.store.groups.keys().collect();
                names.sort_by_cached_key(|n| fold(n));
                for name in names {
                    let on = *name == self.current;
                    let (rect, r) = ui.allocate_exact_size([ui.available_width(), 31.0].into(), Sense::click());
                    let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
                    r.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, on, name));
                    let fill = if on { p.tint } else if r.hovered() || r.context_menu_opened() { p.raise } else { Color32::TRANSPARENT };
                    let stroke = if r.has_focus() { Stroke::new(1.5_f32, p.accent) } else { Stroke::NONE };
                    ui.painter().rect(rect, CornerRadius::same(6), fill, stroke, egui::StrokeKind::Inside);
                    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2([10.0, 0.0].into())).layout(Layout::right_to_left(Align::Center)));
                    if let Some(l) = self.lists.get(name) {
                        inner.label(soft(&inner, number(l.entries.len())));
                    }
                    inner.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let t = RichText::new(name);
                        ui.add(egui::Label::new(if on { t.family(theme::bold()) } else { t }).truncate());
                    });
                    if r.double_clicked() {
                        acts.push(Act::Edit(Kind::Group, name.clone()));
                    } else if r.clicked() {
                        acts.push(Act::Select(name.clone()));
                    }
                    r.context_menu(|ui| {
                        ui.set_min_width(210.0);
                        let n = || name.clone();
                        for item in [
                            Some(("Réglages du groupe…", Act::Edit(Kind::Group, n()))),
                            Some((if self.lists.contains_key(name) { "Relire la liste" } else { "Lire la liste" }, Act::Scan(n()))),
                            None,
                            Some(("Choisir sa destination…", Act::PickDest(n(), false))),
                            Some(("Ouvrir sa destination", Act::OpenDest(n()))),
                            None,
                            Some(("Dupliquer", Act::Duplicate(n()))),
                            Some(("Supprimer…", Act::Delete(n()))),
                        ] {
                            let Some((label, act)) = item else {
                                ui.separator();
                                continue;
                            };
                            if ui.add(Button::new(label).frame(false).min_size([198.0, 28.0].into())).clicked() {
                                acts.push(act);
                                ui.close_menu();
                            }
                        }
                    });
                }
            });
        });
    }

    fn page(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        let p = palette(ctx);
        let frame = Frame::new().fill(p.panel).inner_margin(Margin { left: 20, right: 12, top: 14, bottom: 0 });
        egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
            let name = self.current.clone();
            if name.is_empty() {
                return centered(ui, |ui| {
                    ui.label(RichText::new("Créez votre premier groupe").heading());
                    ui.label(soft(ui, "Un groupe réunit les adresses et les dossiers d'une même console."));
                    if ui.add(primary(ui, "Nouveau groupe")).clicked() {
                        acts.push(Act::Edit(Kind::Group, String::new()));
                    }
                });
            }
            let reading = self.reading.as_ref().filter(|r| r.group == name);
            let total = lines(&self.store.groups[&name]).len();
            ui.horizontal(|ui| {
                right(ui, |ui| {
                    ui.add_space(8.0);
                    if self.lists.contains_key(&name) && reading.is_none() && ui.button("Relire").clicked() {
                        acts.push(Act::Scan(name.clone()));
                    }
                    if ui.button("Réglages du groupe").clicked() {
                        acts.push(Act::Edit(Kind::Group, name.clone()));
                    }
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.add(egui::Label::new(RichText::new(&name).heading()).truncate());
                        let sub = match self.lists.get(&name) {
                            Some(l) => format!("{} dans {}", plural(l.entries.len(), "fichier"), plural(l.sources, "source")),
                            None => plural(total, "source"),
                        };
                        ui.label(soft(ui, sub));
                    });
                });
            });
            ui.add_space(4.0);
            if let Some(r) = reading {
                let done = r.done.load(Ordering::Relaxed);
                let mut stop = false;
                centered(ui, |ui| {
                    ui.label(RichText::new("Lecture des sources").heading());
                    ui.add(egui::ProgressBar::new(done as f32 / r.total.max(1) as f32).desired_width(260.0).desired_height(8.0));
                    ui.label(soft(ui, format!("{done} sur {}", r.total)));
                    stop = ui.button("Annuler").clicked();
                });
                if stop {
                    r.task.abort();
                    self.reading = None;
                }
                return;
            }
            if !self.lists.contains_key(&name) {
                return centered(ui, |ui| {
                    let msg = if total == 0 { "Ce groupe ne contient aucune source." } else { "La liste des jeux n'a pas encore été lue." };
                    ui.label(soft(ui, msg));
                    if total == 0 {
                        if ui.add(primary(ui, "Ajouter des sources")).clicked() {
                            acts.push(Act::Edit(Kind::Group, name.clone()));
                        }
                    } else if ui.add(primary(ui, "Lire la liste")).clicked() {
                        acts.push(Act::Scan(name.clone()));
                    }
                });
            }
            self.problems(ui);
            if self.lists[&name].entries.is_empty() {
                return centered(ui, |ui| {
                    ui.label(RichText::new("Aucun jeu trouvé").heading());
                    ui.label(soft(ui, "Aucune source n'a donné de fichier utilisable."));
                });
            }
            self.filters(ui);
            if self.view.is_empty() {
                let mut clear = false;
                centered(ui, |ui| {
                    ui.label(RichText::new("Aucun jeu ne correspond").heading());
                    ui.label(soft(ui, "Changez la recherche ou les filtres."));
                    clear = ui.button("Effacer les filtres").clicked();
                });
                if clear {
                    self.search.clear();
                    self.region.clear();
                    self.only = false;
                    self.lists.get_mut(&name).unwrap().dat = None;
                    let prefs = Prefs { best: false, hide_unwanted: false, ..self.store.prefs(&name) };
                    let r = self.store.set_prefs(&name, prefs);
                    self.report(r);
                    self.dirty = true;
                }
                return;
            }
            self.table(ui, acts);
        });
    }

    fn problems(&self, ui: &mut egui::Ui) {
        let l = &self.lists[&self.current];
        if l.problems.is_empty() {
            return;
        }
        let p = palette(ui.ctx());
        let n = l.problems.len();
        let title = format!("{} sur {} non {}", plural(n, "source"), l.sources, if n > 1 { "lues" } else { "lue" });
        egui::CollapsingHeader::new(RichText::new(title).color(p.warn)).id_salt(("problèmes", &self.current)).default_open(n < 4).show(ui, |ui| {
            ScrollArea::vertical().max_height(96.0).auto_shrink([false, true]).show(ui, |ui| {
                for x in &l.problems {
                    ui.add(egui::Label::new(format!("{} : {}", x.line, x.error)).wrap());
                }
            });
        });
    }

    fn filters(&mut self, ui: &mut egui::Ui) {
        let name = self.current.clone();
        let mut prefs = self.store.prefs(&name);
        let mut dat = None;
        ui.horizontal_wrapped(|ui| {
            let r = ui.add(TextEdit::singleline(&mut self.search).hint_text("Chercher un jeu").desired_width(190.0).margin(Margin::symmetric(9, 6)));
            text_menu(&r);
            self.dirty |= r.changed();
            let l = &self.lists[&name];
            let label = if self.region.is_empty() { "Toutes les régions" } else { &self.region }.to_string();
            egui::ComboBox::from_id_salt("région").selected_text(label).height(320.0).show_ui(ui, |ui| {
                self.dirty |= ui.selectable_value(&mut self.region, String::new(), "Toutes les régions").changed();
                for (r, n) in &l.regions {
                    self.dirty |= ui.selectable_value(&mut self.region, r.clone(), format!("{r} ({})", number(*n))).changed();
                }
            });
            if !self.store.dats.is_empty() {
                let now = l.dat.as_ref().map_or("", |d| &d.0);
                egui::ComboBox::from_id_salt("dat").selected_text(if now.is_empty() { "Sans liste DAT" } else { now }.to_string()).show_ui(ui, |ui| {
                    for n in std::iter::once("").chain(self.store.dats.keys().map(String::as_str)) {
                        if ui.selectable_label(n == now, if n.is_empty() { "Sans liste DAT" } else { n }).clicked() && n != now {
                            dat = Some(n.to_string());
                        }
                    }
                });
            }
            ui.checkbox(&mut prefs.best, "Une version par jeu");
            ui.checkbox(&mut prefs.hide_unwanted, "Sans démos ni bêtas");
            self.dirty |= ui.checkbox(&mut self.only, "Cochés").changed();
        });
        if prefs != self.store.prefs(&name) {
            let r = self.store.set_prefs(&name, prefs);
            self.report(r);
            self.dirty = true;
        }
        match dat {
            Some(n) if n.is_empty() => {
                self.lists.get_mut(&name).unwrap().dat = None;
                self.dirty = true;
            }
            Some(n) => self.load_dat(ui.ctx(), &n),
            None => {}
        }
        ui.add_space(4.0);
    }

    fn table(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let p = palette(ui.ctx());
        let l = self.lists.get_mut(&self.current).unwrap();
        let on = self.view.iter().filter(|i| l.checked.contains(i)).count();
        let (mut sort, mut all, mut flip) = (None, None, None);
        let wide = ui.available_width() > 620.0;
        let mut t = TableBuilder::new(ui).id_salt(&self.current).striped(false).sense(Sense::click()).cell_layout(Layout::left_to_right(Align::Center)).column(Column::exact(24.0)).column(Column::remainder().clip(true));
        if wide {
            t = t.column(Column::exact(130.0).clip(true)).column(Column::exact(120.0).clip(true));
        }
        let head = |ui: &mut egui::Ui, label: &str, by: Sort, now: (Sort, bool)| {
            let arrow = match now {
                (s, up) if s == by => if up { " ⏶" } else { " ⏷" },
                _ => "",
            };
            ui.add(Button::new(soft(ui, format!("{label}{arrow}"))).frame(false)).clicked().then_some(by)
        };
        let now = self.sort;
        t.column(Column::exact(86.0)).header(30.0, |mut h| {
            h.col(|ui| {
                let mut v = on == self.view.len();
                let some = on > 0 && !v;
                let r = ui.add(egui::Checkbox::without_text(&mut v).indeterminate(some)).on_hover_text("Cocher tout ce qui est affiché");
                if r.changed() {
                    all = Some(v);
                }
            });
            h.col(|ui| sort = sort.or(head(ui, "Jeu", Sort::Name, now)));
            if wide {
                h.col(|ui| sort = sort.or(head(ui, "Région", Sort::Region, now)));
                h.col(|ui| drop(ui.label(soft(ui, "Langues"))));
            }
            h.col(|ui| right(ui, |ui| { ui.add_space(6.0); sort = sort.or(head(ui, "Taille", Sort::Size, now)) }));
        })
        .body(|body| {
            body.rows(ROW, self.view.len(), |mut row| {
                let i = row.index();
                let e = &l.entries[self.view[i]];
                let mut checked = l.checked.contains(&e.id);
                row.set_selected(checked);
                row.col(|ui| {
                    ui.add_space(2.0);
                    if ui.checkbox(&mut checked, "").changed() {
                        flip = Some(i);
                    }
                });
                row.col(|ui| {
                    if l.present.contains(&e.id) {
                        ui.label(RichText::new("déjà là").small().color(p.accent));
                    }
                    ui.label(if e.title.is_empty() { &e.name } else { &e.title });
                    ui.add(egui::Label::new(soft(ui, e.tags.join(", ")).small()).truncate());
                });
                if wide {
                    row.col(|ui| drop(ui.add(egui::Label::new(soft(ui, e.regions.join(", "))).truncate())));
                    row.col(|ui| drop(ui.add(egui::Label::new(soft(ui, e.langs.join(", "))).truncate())));
                }
                row.col(|ui| right(ui, |ui| {
                    ui.add_space(6.0);
                    ui.label(if e.size > 0 { bytes(e.size) } else { String::new() });
                }));
                let r = row.response().on_hover_text(&e.name);
                if r.clicked() {
                    flip = Some(i);
                }
                r.context_menu(|ui| {
                    ui.set_min_width(210.0);
                    let mut item = |label: &str| {
                        let hit = ui.add(Button::new(label).frame(false).min_size([198.0, 28.0].into())).clicked();
                        if hit {
                            ui.close_menu();
                        }
                        hit
                    };
                    if item(if checked { "Décocher" } else { "Cocher" }) {
                        flip = Some(i);
                    }
                    if item("Cocher tout ce qui est affiché") {
                        all = Some(true);
                    }
                    if item("Décocher tout ce qui est affiché") {
                        all = Some(false);
                    }
                    if item("Copier le nom du fichier") {
                        r.ctx.copy_text(e.name.clone());
                    }
                    if on > 0 && item("Récupérer les jeux cochés") {
                        acts.push(Act::Download);
                    }
                });
            });
        });
        let shift = ui.input(|i| i.modifiers.shift);
        if let Some(i) = flip {
            let v = !l.checked.contains(&self.view[i]);
            let from = if shift { self.anchor.unwrap_or(i) } else { i };
            for id in &self.view[from.min(i)..=from.max(i)] {
                if v { l.checked.insert(*id) } else { l.checked.remove(id) };
            }
            self.anchor = Some(i);
        }
        if let Some(v) = all {
            for id in &self.view {
                if v { l.checked.insert(*id) } else { l.checked.remove(id) };
            }
        }
        if let Some(by) = sort {
            self.sort = if now.0 == by { (by, !now.1) } else { (by, by != Sort::Size) };
            self.dirty = true;
        }
    }

    fn footer(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        let p = palette(ctx);
        egui::TopBottomPanel::bottom("pied").frame(Frame::new().fill(p.panel).inner_margin(Margin::symmetric(20, 11))).show(ctx, |ui| {
            let dest = self.store.dest(&self.current);
            let (mut n, mut size, mut picked) = (0, 0, 0);
            if let Some(l) = self.lists.get(&self.current) {
                for i in &l.checked {
                    picked += 1;
                    if !l.present.contains(i) {
                        n += 1;
                        size += l.entries[*i].size;
                    }
                }
            }
            ui.horizontal(|ui| {
                right(ui, |ui| {
                    let label = match (n, picked) {
                        (0, 0) => "Cochez des jeux".to_string(),
                        (0, _) => "Tout est déjà là".to_string(),
                        _ if size > 0 => format!("Récupérer {} ({})", plural(n, "fichier"), bytes(size)),
                        _ => format!("Récupérer {}", plural(n, "fichier")),
                    };
                    let b = if n > 0 { primary(ui, label) } else { Button::new(label) };
                    if ui.add_enabled(n > 0, b.min_size([150.0, 36.0].into())).clicked() {
                        acts.push(Act::Download);
                    }
                    if self.free.is_some_and(|f| size > f) {
                        ui.label(RichText::new("Place insuffisante").color(p.bad));
                    } else if let (Some(f), true) = (self.free, picked > 0) {
                        ui.label(soft(ui, format!("{} libres", bytes(f))));
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.label(soft(ui, "Destination"));
                        let text = if dest.is_empty() { "à choisir".to_string() } else if self.dest_ok { dest.clone() } else { format!("{dest} (inexistant)") };
                        let color = if self.dest_ok { p.accent } else { p.warn };
                        let r = ui.add(egui::Label::new(RichText::new(text).color(color).underline()).truncate().sense(Sense::click()));
                        let r = r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Changer la destination de ce groupe");
                        if r.clicked() {
                            acts.push(Act::PickDest(self.current.clone(), false));
                        }
                    });
                });
            });
        });
    }

    fn downloads(&mut self, ctx: &egui::Context) {
        let q = self.queue.clone();
        if q.total == 0 {
            return;
        }
        let p = palette(ctx);
        egui::TopBottomPanel::bottom("file").frame(Frame::new().fill(p.raise).inner_margin(Margin::symmetric(20, 10))).show(ctx, |ui| {
            let over = !q.busy();
            let finished = q.finished + q.failed;
            ui.horizontal(|ui| {
                right(ui, |ui| {
                    if ui.button(if self.details { "Réduire" } else { "Détails" }).clicked() {
                        self.details = !self.details;
                    }
                    if ui.button(if over { "Fermer" } else { "Tout annuler" }).clicked() {
                        if over { self.manager.clear() } else { self.manager.cancel() }
                    }
                    if !over && ui.button(if q.paused { "Reprendre" } else { "Pause" }).clicked() {
                        if q.paused { self.manager.resume() } else { self.manager.pause() }
                    }
                    if q.failed > 0 && ui.button("Réessayer les échecs").clicked() {
                        self.manager.retry();
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let title = match () {
                            _ if over && q.failed > 0 => "Terminé avec des échecs",
                            _ if over => "Terminé",
                            _ if q.paused => "En pause",
                            _ => "Récupération en cours",
                        };
                        ui.label(RichText::new(title).family(theme::bold()));
                        let mut info = vec![format!("{} sur {}", number(finished), plural(q.total, "fichier"))];
                        if q.failed > 0 {
                            info.push(plural(q.failed, "échec"));
                        }
                        if !over && !q.paused && q.speed > 1024.0 {
                            info.push(format!("{}/s", bytes(q.speed as u64)));
                            if q.size > q.bytes {
                                info.push(format!("reste {}", duration((q.size - q.bytes) as f64 / q.speed)));
                            }
                        }
                        ui.add(egui::Label::new(soft(ui, info.join(", "))).truncate());
                    });
                });
            });
            let part = if q.size > 0 { q.bytes as f32 / q.size as f32 } else { finished as f32 / q.total as f32 };
            ui.add(egui::ProgressBar::new(part).desired_height(7.0).fill(p.accent));
            if !self.details {
                return;
            }
            ScrollArea::vertical().max_height((ctx.screen_rect().height() * 0.24).max(80.0)).auto_shrink([false, true]).show_rows(ui, 24.0, q.jobs.len(), |ui, range| {
                for j in &q.jobs[range] {
                    ui.horizontal(|ui| {
                        ui.set_height(24.0);
                        right(ui, |ui| {
                            ui.add_space(12.0);
                            match j.status {
                                Status::Failed => drop(ui.label(RichText::new(&j.note).color(p.bad))),
                                Status::Active if !j.note.is_empty() => drop(ui.add(egui::Label::new(soft(ui, &j.note)).truncate())),
                                Status::Active => {
                                    ui.label(soft(ui, format!("{} sur {}", bytes(j.bytes), bytes(j.size))));
                                    ui.add(egui::ProgressBar::new(j.bytes as f32 / j.size.max(1) as f32).desired_width(110.0).desired_height(6.0).fill(p.accent));
                                }
                                Status::Present => drop(ui.label(soft(ui, "déjà là"))),
                                _ => drop(ui.label(soft(ui, format!("terminé, {}", bytes(j.size))))),
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(egui::Label::new(&j.name).truncate()));
                        });
                    });
                }
            });
        });
    }

    fn toast(&mut self, ctx: &egui::Context) {
        if self.toast.as_ref().is_some_and(|(_, t)| t.elapsed() > Duration::from_secs(6)) {
            self.toast = None;
        }
        if let Some((msg, _)) = &self.toast {
            let p = palette(ctx);
            egui::Area::new("message".into()).order(egui::Order::Tooltip).anchor(egui::Align2::CENTER_BOTTOM, [0.0, -76.0]).show(ctx, |ui| {
                Frame::new().fill(p.ink).corner_radius(7).inner_margin(Margin::symmetric(15, 9)).show(ui, |ui| ui.label(RichText::new(msg).color(p.panel)));
            });
            ctx.request_repaint_after(Duration::from_secs(1));
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.dialog.take() else { return };
        let modal = Modal::new("dialogue".into()).frame(Frame::window(&ctx.style()).inner_margin(22));
        let mut keep = true;
        let r = modal.show(ctx, |ui| {
            ui.set_width(520.0_f32.min(ctx.screen_rect().width() - 80.0));
            match &mut d {
                Dialog::Edit(e) => keep = self.edit_dialog(ui, e),
                Dialog::Settings { draft, access, secret, error } => {
                    let h = ctx.screen_rect().height() - 150.0;
                    let mut dat = None;
                    ScrollArea::vertical().max_height(h).show(ui, |ui| dat = self.settings_form(ui, draft, access, secret));
                    keep = self.settings_buttons(ui, draft, access, secret, error);
                    if let Some(n) = dat {
                        // Garde les réglages déjà changés avant d'ouvrir la liste DAT.
                        self.apply_settings(draft.clone());
                        self.open_edit(Kind::Dat, &n, true);
                        keep = false;
                    }
                }
                Dialog::Delete(kind, name) => {
                    ui.label(RichText::new(format!("Supprimer « {name} » ?")).heading());
                    ui.label("Les jeux déjà récupérés restent sur votre PC.");
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Supprimer").clicked() {
                            let r = self.store.delete(*kind, name);
                            self.report(r);
                            self.lists.remove(name.as_str());
                            if let Some(r) = self.reading.take_if(|r| r.group == *name) {
                                r.task.abort();
                            }
                            if !self.store.groups.contains_key(&self.current) {
                                let next = self.store.groups.keys().next().cloned().unwrap_or_default();
                                self.select(&next);
                            }
                            keep = false;
                        }
                        keep &= !ui.button("Annuler").clicked();
                    });
                }
                Dialog::Quit => {
                    ui.label(RichText::new("Des téléchargements sont en cours").heading());
                    ui.label("Si vous quittez, la file sera perdue. Les fichiers incomplets reprendront là où ils en étaient quand vous les relancerez.");
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.add(primary(ui, "Rester")).clicked() {
                            keep = false;
                        }
                        if ui.button("Quitter").clicked() {
                            self.quitting = true;
                            ctx.send_viewport_cmd(ViewportCommand::Close);
                            keep = false;
                        }
                    });
                }
            }
        });
        // Un clic à côté ne ferme pas : on perdrait ce qui a été tapé.
        if ctx.input(|i| i.key_pressed(Key::Escape)) && r.is_top_modal && !r.any_popup_open {
            keep = false;
        }
        if self.dialog.is_none() {
            if keep {
                self.dialog = Some(d);
            } else if matches!(&d, Dialog::Edit(e) if e.back) {
                self.open_settings();
            }
        }
    }

    fn edit_dialog(&mut self, ui: &mut egui::Ui, e: &mut Edit) -> bool {
        let p = palette(ui.ctx());
        let group = e.kind == Kind::Group;
        let title = match (group, e.old.is_empty()) {
            (true, true) => "Nouveau groupe",
            (true, false) => "Réglages du groupe",
            (false, true) => "Nouvelle liste DAT",
            (false, false) => "Liste DAT",
        };
        ui.label(RichText::new(title).heading());
        let l = ui.label("Nom");
        let r = ui.add(TextEdit::singleline(&mut e.name).desired_width(f32::INFINITY).margin(Margin::symmetric(9, 6))).labelled_by(l.id);
        text_menu(&r);
        if std::mem::take(&mut e.focus) {
            r.request_focus();
        }
        let l = ui.label(if group { "Sources, une par ligne" } else { "Fichiers ou adresses DAT, un par ligne" });
        ScrollArea::both().id_salt("sources").max_height(150.0).show(ui, |ui| {
            let r = ui.add(TextEdit::multiline(&mut e.text).code_editor().desired_rows(7).desired_width(f32::INFINITY)).labelled_by(l.id);
            text_menu(&r);
        });
        if group {
            ui.label(soft(ui, "Un dossier du PC, une collection archive.org, ou la page de fichiers d'un serveur web comme un NAS.").small());
            if ui.button("Ajouter un dossier…").clicked() {
                self.pick_folder(ui.ctx(), Target::EditSource, "");
            }
            ui.separator();
            egui::Grid::new("réglages").num_columns(2).spacing([16.0, 9.0]).show(ui, |ui| {
                ui.label("Destination");
                ui.horizontal(|ui| {
                    if ui.button("Choisir…").clicked() {
                        self.pick_folder(ui.ctx(), Target::EditDest, e.prefs.dest.as_deref().unwrap_or(&self.store.settings.dest));
                    }
                    if e.prefs.dest.is_some() && ui.button("Remettre le réglage général").clicked() {
                        e.prefs.dest = None;
                    }
                    let text = e.prefs.dest.clone().map(RichText::new).unwrap_or_else(|| soft(ui, "celle des réglages généraux"));
                    ui.add(egui::Label::new(text).truncate());
                });
                ui.end_row();
                ui.label("Langue préférée");
                let general = format!("Réglage général ({})", lang_name(&self.store.settings.lang));
                let now = e.prefs.lang.as_deref().map_or(general.clone(), |l| lang_name(l).into());
                egui::ComboBox::from_id_salt("langue").selected_text(now).show_ui(ui, |ui| {
                    ui.selectable_value(&mut e.prefs.lang, None, general);
                    for (code, name) in LANGS {
                        ui.selectable_value(&mut e.prefs.lang, Some(code.to_string()), *name);
                    }
                });
                ui.end_row();
                ui.label("Sous-dossiers locaux");
                let general = format!("Réglage général ({})", if self.store.settings.recursive { "lus" } else { "ignorés" });
                let text = |v| match v {
                    None => general.clone(),
                    Some(true) => "Lus".into(),
                    Some(false) => "Ignorés".into(),
                };
                egui::ComboBox::from_id_salt("sous-dossiers").selected_text(text(e.prefs.recursive)).show_ui(ui, |ui| {
                    for v in [None, Some(true), Some(false)] {
                        ui.selectable_value(&mut e.prefs.recursive, v, text(v));
                    }
                });
                ui.end_row();
                ui.label("Affichage");
                ui.vertical(|ui| {
                    ui.checkbox(&mut e.prefs.best, "Une version par jeu");
                    ui.checkbox(&mut e.prefs.hide_unwanted, "Sans démos ni bêtas");
                });
                ui.end_row();
            });
        }
        if !e.error.is_empty() {
            ui.label(RichText::new(&e.error).color(p.bad));
        }
        ui.add_space(6.0);
        let mut keep = true;
        ui.horizontal(|ui| {
            if !e.old.is_empty() && ui.button(RichText::new("Supprimer…").color(p.bad)).clicked() {
                self.dialog = Some(Dialog::Delete(e.kind, e.old.clone()));
                keep = false;
            }
            right(ui, |ui| {
                if ui.add(primary(ui, "Enregistrer")).clicked() {
                    match self.save_edit(e) {
                        Ok(()) => keep = false,
                        Err(x) => e.error = x,
                    }
                }
                keep &= !ui.button("Annuler").clicked();
            });
        });
        keep
    }

    /// Rend la liste DAT à ouvrir, le cas échéant (vide : nouvelle).
    fn settings_form(&self, ui: &mut egui::Ui, s: &mut crate::store::Settings, access: &mut String, secret: &mut String) -> Option<String> {
        let mut dat = None;
        ui.label(RichText::new("Réglages").heading());
        ui.label(soft(ui, "Valables pour tous les groupes, sauf ceux qui ont leurs propres réglages.").small());
        egui::Grid::new("généraux").num_columns(2).spacing([16.0, 9.0]).show(ui, |ui| {
            ui.label("Destination");
            ui.horizontal(|ui| {
                if ui.button("Choisir…").clicked() {
                    self.pick_folder(ui.ctx(), Target::General, &s.dest);
                }
                ui.add(egui::Label::new(if s.dest.is_empty() { soft(ui, "à choisir") } else { RichText::new(&s.dest) }).truncate());
            });
            ui.end_row();
            ui.label("Langue préférée");
            lang_combo(ui, "langue-générale", &mut s.lang);
            ui.end_row();
            ui.label("Téléchargements simultanés");
            ui.add(egui::Slider::new(&mut s.parallel, 1..=10));
            ui.end_row();
        });
        ui.checkbox(&mut s.strict, "Écarter les jeux sans cette langue ni l'anglais");
        ui.checkbox(&mut s.recursive, "Lire les sous-dossiers des dossiers locaux");
        ui.checkbox(&mut s.check_md5, "Contrôler chaque fichier après réception (MD5)");
        ui.separator();
        ui.label("Listes DAT");
        ui.horizontal_wrapped(|ui| {
            for n in self.store.dats.keys() {
                if ui.button(n).clicked() {
                    dat = Some(n.clone());
                }
            }
            if ui.button("Ajouter…").clicked() {
                dat = Some(String::new());
            }
        });
        ui.separator();
        ui.collapsing("Compte archive.org (facultatif)", |ui| {
            let has = self.store.auth().is_some();
            ui.label(soft(ui, if has { "Des clés sont enregistrées. Remplissez les deux champs pour les remplacer." } else { "Utile seulement pour les fichiers réservés aux comptes connectés." }).small());
            for (label, v, hide) in [("Clé d'accès", access, false), ("Clé secrète", secret, true)] {
                let l = ui.label(label);
                text_menu(&ui.add(TextEdit::singleline(v).password(hide).desired_width(f32::INFINITY).margin(Margin::symmetric(9, 6))).labelled_by(l.id));
            }
        });
        ui.label(soft(ui, format!("Enregistré dans {}", self.store.dir.display())).small());
        dat
    }

    fn settings_buttons(&mut self, ui: &mut egui::Ui, s: &mut crate::store::Settings, access: &str, secret: &str, error: &mut String) -> bool {
        if !error.is_empty() {
            ui.label(RichText::new(error.as_str()).color(palette(ui.ctx()).bad));
        }
        ui.add_space(6.0);
        let mut keep = true;
        ui.horizontal(|ui| {
            right(ui, |ui| {
                if ui.add(primary(ui, "Enregistrer")).clicked() {
                    let (a, b) = (access.trim(), secret.trim());
                    if a.is_empty() != b.is_empty() {
                        *error = "Remplissez les deux clés archive.org, ou aucune.".into();
                    } else {
                        if !a.is_empty() {
                            (s.access, s.secret) = (a.into(), b.into());
                        }
                        self.apply_settings(s.clone());
                        keep = false;
                    }
                }
                keep &= !ui.button("Annuler").clicked();
            });
        });
        keep
    }

    fn apply_settings(&mut self, s: crate::store::Settings) {
        self.store.settings = s;
        let r = self.store.save_settings();
        self.report(r);
        *self.fetch.auth.write().unwrap() = self.store.auth();
        self.manager.configure(self.store.settings.parallel, self.store.settings.check_md5);
        self.recompute_all();
        self.dest_checked = None;
    }
}

fn centered(ui: &mut egui::Ui, f: impl FnOnce(&mut egui::Ui)) {
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.36).max(10.0));
        ui.spacing_mut().item_spacing.y = 11.0;
        f(ui);
    });
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.ui(ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{kittest::Queryable, Harness};

    fn harness(dir: &Path) -> Harness<'static, App> {
        let store = Store::open(dir).unwrap();
        let ctx = egui::Context::default();
        let mut ready = false;
        let draw = move |ctx: &egui::Context, a: &mut App| {
            // Les polices ne sont utilisables qu'à l'image suivante.
            if std::mem::replace(&mut ready, true) { a.ui(ctx) } else { theme::setup(ctx) }
        };
        let mut h = Harness::builder().with_size([1200.0, 800.0]).build_state(draw, App::new(&ctx, store));
        h.run_steps(3);
        h
    }

    fn right_click(h: &mut Harness<'static, App>, label: &str) {
        let b = h.get_all_by_label(label).next().unwrap().raw_bounds().unwrap();
        let pos = egui::pos2(((b.x0 + b.x1) / 2.0) as f32, ((b.y0 + b.y1) / 2.0) as f32);
        for pressed in [true, false] {
            h.input_mut().events.extend([
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() },
            ]);
            h.step();
        }
        h.run_steps(3);
    }

    fn click(h: &mut Harness<'static, App>, label: &str) {
        h.get_all_by_label(label).next().unwrap().simulate_click();
        h.run_steps(4);
    }

    fn wait(h: &mut Harness<'static, App>, f: impl Fn(&App) -> bool) {
        for _ in 0..300 {
            h.step();
            if f(h.state()) {
                h.run_steps(3);
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("rien ne se passe");
    }

    #[test]
    fn whole_journey() {
        let (data, games, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        for n in ["Blue Comet (USA).zip", "Blue Comet (Europe) (En,Fr).zip", "Tiny Rover (USA) (Beta).zip", "Tiny Rover (Japan).zip"] {
            std::fs::write(games.path().join(n), n).unwrap();
        }
        let groups = serde_json::json!({ "Console A": games.path(), "Console B": "" });
        std::fs::write(data.path().join("RomGoGetter_groups.json"), groups.to_string()).unwrap();
        let mut h = harness(data.path());

        // Clic droit : le menu du groupe s'ouvre et permet de lire la liste.
        right_click(&mut h, "Console A");
        for item in ["Réglages du groupe…", "Dupliquer", "Supprimer…", "Choisir sa destination…"] {
            h.get_by_label(item);
        }
        click(&mut h, "Lire la liste");
        wait(&mut h, |a| a.lists.contains_key("Console A"));
        assert_eq!(h.state().view.len(), 2); // une version de chaque jeu
        h.get_by_label("Cochez des jeux");

        // Un clic sur la ligne coche le jeu.
        click(&mut h, "Blue Comet");
        assert_eq!(h.state().lists["Console A"].checked.len(), 1);

        // Destination propre au groupe, sans toucher aux autres.
        h.state().tx.send(Event::Folder(Target::General, "x".into())).unwrap();
        h.state_mut().store.settings.dest = data.path().display().to_string();
        h.state().tx.send(Event::Folder(Target::Dest("Console A".into(), true), out.path().into())).unwrap();
        wait(&mut h, |a| a.queue.finished == 1);
        assert!(out.path().join("Blue Comet (Europe) (En,Fr).zip").exists());
        assert_eq!(h.state().store.dest("Console B"), data.path().display().to_string());
        h.get_by_label("Tout est déjà là");

        // Réglages du groupe : renommer garde la liste et la destination.
        right_click(&mut h, "Console B");
        click(&mut h, "Réglages du groupe…");
        assert!(matches!(&h.state().dialog, Some(Dialog::Edit(e)) if e.name == "Console B"));
        if let Some(Dialog::Edit(e)) = &mut h.state_mut().dialog {
            e.name = "Console A".into();
        }
        click(&mut h, "Enregistrer");
        h.get_by_label("Ce nom est déjà utilisé.");
        click(&mut h, "Annuler");
        assert!(h.state().dialog.is_none());

        right_click(&mut h, "Console B");
        click(&mut h, "Dupliquer");
        assert_eq!(h.state().current, "Console B (copie)");
        right_click(&mut h, "Console B (copie)");
        click(&mut h, "Supprimer…");
        click(&mut h, "Supprimer");
        assert_eq!(h.state().store.groups.len(), 2);

        // Tout est bien sur le disque.
        let s = Store::open(data.path()).unwrap();
        assert_eq!(s.prefs("Console A").dest.as_deref(), out.path().to_str());
    }

    #[test]
    fn search_and_formats() {
        for (q, s, want) in [("ete", "Un Été (France)", true), ("blue usa", "Blue Comet (USA)", true), ("b*comet", "Blue Comet", true), ("/^t/", "Tiny", true), ("/[/", "x", false), ("", "x", true), ("rover", "Comet", false)] {
            assert_eq!(matcher(q)(s), want, "{q}");
        }
        assert_eq!((number(1234567), bytes(1536 * 1024 * 1024), bytes(900)), ("1\u{a0}234\u{a0}567".into(), "1,5 Go".into(), "900 o".into()));
    }
}
