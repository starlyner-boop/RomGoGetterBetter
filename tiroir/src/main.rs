//! Tiroir trie une collection de jeux et récupère ceux que l'on choisit.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod download;
mod parse;
mod sources;
mod store;
mod theme;

use eframe::egui;
use std::fs::{self, File};
use std::path::{Path, PathBuf};

/// À côté de l'application si possible, sinon dans le profil de l'utilisateur.
fn data_dir() -> PathBuf {
    if let Some(i) = std::env::args().position(|a| a == "--data") {
        return std::env::args().nth(i + 1).unwrap_or_default().into();
    }
    let here = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default();
    let probe = here.join(".tiroir-essai");
    if File::create(&probe).is_ok() {
        let _ = fs::remove_file(probe);
        return here;
    }
    let base = std::env::var_os("APPDATA").or(std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default();
    let dir = base.join("Tiroir");
    let _ = fs::create_dir_all(&dir);
    for f in ["RomGoGetter_groups.json", "RomGoGetter_dat_groups.json", "RomGoGetter_settings.json", "Tiroir_settings.json"] {
        if !dir.join(f).exists() {
            let _ = fs::copy(here.join(f), dir.join(f));
        }
    }
    dir
}

fn run() -> Result<(), String> {
    let dir = data_dir();
    // Deux fenêtres sur les mêmes fichiers s'écraseraient l'une l'autre.
    let lock = File::create(dir.join("Tiroir.lock")).map_err(|_| format!("Dossier inaccessible : {}", dir.display()))?;
    if matches!(lock.try_lock(), Err(fs::TryLockError::WouldBlock)) {
        return Err("Tiroir est déjà ouvert.".into());
    }
    let store = store::Store::open(&dir)?;
    let icon = image::load_from_memory(include_bytes!("../icon.png")).expect("icône").into_rgba8();
    let icon = egui::IconData { width: icon.width(), height: icon.height(), rgba: icon.into_raw() };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1220.0, 780.0]).with_min_inner_size([720.0, 480.0]).with_icon(icon),
        centered: true,
        ..Default::default()
    };
    eframe::run_native("Tiroir", options, Box::new(|cc| Ok(Box::new(app::App::new(&cc.egui_ctx, store)))))
        .map_err(|e| format!("La fenêtre n'a pas pu s'ouvrir : {e}"))
}

fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        rfd::MessageDialog::new().set_title("Tiroir").set_description(e).set_level(rfd::MessageLevel::Error).show();
        std::process::exit(1);
    }
}
