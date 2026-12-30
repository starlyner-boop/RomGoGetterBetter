# Tiroir

Application Windows native, en Rust, pour trier une collection de jeux et récupérer ceux que l'on choisit.
Un seul `Tiroir.exe`, sans installation.

Réécriture complète, inspirée de [RomGoGetter](https://github.com/shokoe/RomGoGetter) de Shoko (licence MIT).
Elle relit et enregistre les mêmes fichiers `RomGoGetter_groups.json` et `RomGoGetter_dat_groups.json`,
et reprend au premier lancement la destination et les clés de `RomGoGetter_settings.json`.

Un clic droit sur un groupe donne ses réglages : nom, sources, destination, langue, sous-dossiers et affichage.

## Sources

- dossiers locaux ;
- collections archive.org (`archive.org/download/…`, `archive.org/details/…`, contenu d'un zip) ;
- pages de fichiers d'un serveur web (Apache, nginx, NAS).

lolroms et Minerva ne sont pas pris en charge. Le Top N et les listes de compatibilité des émulateurs n'ont pas été repris.

N'utilisez Tiroir que pour des jeux que vous avez le droit de copier.

## Compiler

    cargo test
    cargo build --release

Depuis Linux, pour Windows : `rustup target add x86_64-pc-windows-gnu`, le paquet `gcc-mingw-w64-x86-64`,
puis `cargo build --release --target x86_64-pc-windows-gnu`.

Option : `--data DOSSIER` pour choisir où sont les groupes et les réglages.
