//! Groupes et réglages, enregistrés à côté de l'application.
//!
//! Les groupes gardent les fichiers et le format de RomGoGetter. Les réglages
//! propres à chaque groupe sont dans `Tiroir_settings.json`.

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const GROUPS: &str = "RomGoGetter_groups.json";
const DATS: &str = "RomGoGetter_dat_groups.json";
const OLD_SETTINGS: &str = "RomGoGetter_settings.json";
const SETTINGS: &str = "Tiroir_settings.json";

/// Réglages d'un groupe. `None` : comme les réglages généraux.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recursive: Option<bool>,
    pub best: bool,
    #[serde(rename = "hideUnwanted")]
    pub hide_unwanted: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs { dest: None, lang: None, recursive: None, best: true, hide_unwanted: true }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub dest: String,
    pub lang: String,
    pub strict: bool,
    pub parallel: usize,
    #[serde(rename = "checkMD5")]
    pub check_md5: bool,
    pub recursive: bool,
    pub group: String,
    pub access: String,
    pub secret: String,
    pub prefs: BTreeMap<String, Prefs>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            dest: String::new(),
            lang: "Fr".into(),
            strict: false,
            parallel: 3,
            check_md5: true,
            recursive: false,
            group: String::new(),
            access: String::new(),
            secret: String::new(),
            prefs: BTreeMap::new(),
        }
    }
}

type Table = BTreeMap<String, String>;

pub struct Store {
    pub dir: PathBuf,
    pub settings: Settings,
    pub groups: Table,
    pub dats: Table,
}

fn read<T: DeserializeOwned>(p: &Path) -> Result<Option<T>, String> {
    let text = match std::fs::read_to_string(p) {
        Ok(t) => t,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(format!("Fichier illisible : {}", p.display())),
    };
    serde_json::from_str(text.trim_start_matches('\u{feff}')).map(Some).map_err(|e| format!("Fichier abîmé : {} ({e})", p.display()))
}

/// Remplace le fichier d'un coup et garde la version précédente en `.bak`.
fn write<T: Serialize>(p: &Path, v: &T) -> Result<(), String> {
    let err = |_| format!("Enregistrement impossible dans {}", p.parent().unwrap_or(p).display());
    let with = |ext: &str| PathBuf::from(format!("{}{ext}", p.display()));
    std::fs::write(with(".tmp"), serde_json::to_vec_pretty(v).unwrap()).map_err(err)?;
    if p.exists() {
        let _ = std::fs::copy(p, with(".bak"));
    }
    std::fs::rename(with(".tmp"), p).map_err(err)
}

pub fn lines(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for l in s.lines().map(|l| l.trim().trim_matches('"').trim()) {
        if !l.is_empty() && !out.iter().any(|x| x == l) {
            out.push(l.into());
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Group,
    Dat,
}

impl Store {
    pub fn open(dir: &Path) -> Result<Store, String> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Old {
            dest_dir: String,
            url_group: String,
            access: String,
            secret: String,
            parallel: usize,
        }
        let mut settings = match read(&dir.join(SETTINGS))? {
            Some(s) => s,
            None => {
                let old: Old = read(&dir.join(OLD_SETTINGS)).ok().flatten().unwrap_or_default();
                let parallel = if old.parallel > 0 { old.parallel } else { 3 };
                Settings { dest: old.dest_dir, group: old.url_group, access: old.access, secret: old.secret, parallel, ..Default::default() }
            }
        };
        settings.parallel = settings.parallel.clamp(1, 10);
        Ok(Store {
            dir: dir.into(),
            settings,
            groups: read(&dir.join(GROUPS))?.unwrap_or_default(),
            dats: read(&dir.join(DATS))?.unwrap_or_default(),
        })
    }

    pub fn save_settings(&self) -> Result<(), String> {
        write(&self.dir.join(SETTINGS), &self.settings)
    }

    pub fn table(&self, kind: Kind) -> &Table {
        match kind {
            Kind::Group => &self.groups,
            Kind::Dat => &self.dats,
        }
    }

    fn replace(&mut self, kind: Kind, next: Table) -> Result<(), String> {
        let (slot, file) = match kind {
            Kind::Group => (&mut self.groups, GROUPS),
            Kind::Dat => (&mut self.dats, DATS),
        };
        write(&self.dir.join(file), &next)?;
        *slot = next;
        Ok(())
    }

    /// Crée, modifie ou renomme, sans jamais écraser un autre groupe.
    pub fn save(&mut self, kind: Kind, old: &str, name: &str, text: &str, prefs: Prefs) -> Result<(), String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("Donnez un nom.".into());
        }
        if name != old && self.table(kind).contains_key(name) {
            return Err("Ce nom est déjà utilisé.".into());
        }
        let mut next = self.table(kind).clone();
        next.remove(old);
        next.insert(name.into(), lines(text).join("\n"));
        self.replace(kind, next)?;
        if kind == Kind::Group {
            self.settings.prefs.remove(old);
            self.set_prefs(name, prefs)?;
        }
        Ok(())
    }

    pub fn delete(&mut self, kind: Kind, name: &str) -> Result<(), String> {
        let mut next = self.table(kind).clone();
        next.remove(name);
        self.replace(kind, next)?;
        if kind == Kind::Group {
            self.settings.prefs.remove(name);
            self.save_settings()?;
        }
        Ok(())
    }

    pub fn prefs(&self, name: &str) -> Prefs {
        self.settings.prefs.get(name).cloned().unwrap_or_default()
    }

    pub fn set_prefs(&mut self, name: &str, prefs: Prefs) -> Result<(), String> {
        if prefs == Prefs::default() {
            self.settings.prefs.remove(name);
        } else {
            self.settings.prefs.insert(name.into(), prefs);
        }
        self.save_settings()
    }

    pub fn dest(&self, group: &str) -> String {
        self.prefs(group).dest.unwrap_or_else(|| self.settings.dest.clone())
    }

    pub fn lang(&self, group: &str) -> String {
        self.prefs(group).lang.unwrap_or_else(|| self.settings.lang.clone())
    }

    pub fn recursive(&self, group: &str) -> bool {
        self.prefs(group).recursive.unwrap_or(self.settings.recursive)
    }

    pub fn auth(&self) -> Option<String> {
        let s = &self.settings;
        (!s.access.is_empty() && !s.secret.is_empty()).then(|| format!("LOW {}:{}", s.access, s.secret))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_and_protects() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        std::fs::write(d.join(GROUPS), r#"{"A":"https://a\nhttps://b","B":"x"}"#).unwrap();
        std::fs::write(d.join(OLD_SETTINGS), r#"{"dest_dir":"X:\\t","url_group":"B","parallel":4,"mode":"IGDB Top"}"#).unwrap();
        let mut s = Store::open(d).unwrap();
        assert_eq!((s.settings.dest.as_str(), s.settings.group.as_str(), s.settings.parallel), ("X:\\t", "B", 4));
        assert!(s.save(Kind::Group, "", "A", "z", Prefs::default()).is_err());
        let p = Prefs { dest: Some("D:\\a".into()), lang: Some("Ja".into()), ..Default::default() };
        s.save(Kind::Group, "A", "C", " u \n\nu\nv", p.clone()).unwrap();
        let mut s = Store::open(d).unwrap();
        assert_eq!(s.groups.keys().collect::<Vec<_>>(), ["B", "C"]);
        assert_eq!((s.groups["C"].as_str(), s.prefs("C"), s.dest("B").as_str(), s.dest("C").as_str()), ("u\nv", p, "X:\\t", "D:\\a"));
        s.delete(Kind::Group, "C").unwrap();
        assert!(Store::open(d).unwrap().settings.prefs.is_empty());
        assert!(d.join("RomGoGetter_groups.json.bak").exists());
        std::fs::write(d.join(GROUPS), "{oups").unwrap();
        assert!(Store::open(d).is_err());
    }

    #[test]
    fn reads_version_1_settings() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(SETTINGS), r#"{"dest":"C:\\J","lang":"En","strict":true,"parallel":2,"checkMD5":false,"recursive":true,"group":"g","access":"a","secret":"b"}"#).unwrap();
        let s = Store::open(dir.path()).unwrap();
        assert_eq!((s.settings.lang.as_str(), s.settings.check_md5, s.auth().as_deref()), ("En", false, Some("LOW a:b")));
    }
}
