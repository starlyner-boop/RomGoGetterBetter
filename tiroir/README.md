# Tiroir

Application Windows pour trier une collection de jeux et récupérer ceux que l'on choisit.
Un seul `Tiroir.exe`, sans installation. Elle s'ouvre dans une fenêtre Edge, ou dans le navigateur par défaut.

Réécriture complète, inspirée de [RomGoGetter](https://github.com/shokoe/RomGoGetter) de Shoko (licence MIT).
Elle relit et enregistre les mêmes fichiers `RomGoGetter_groups.json` et `RomGoGetter_dat_groups.json`,
et reprend au premier lancement la destination et les clés de `RomGoGetter_settings.json`.

## Sources

- dossiers locaux ;
- collections archive.org (`archive.org/download/…`, `archive.org/details/…`, contenu d'un zip) ;
- pages de fichiers d'un serveur web (Apache, nginx, NAS).

lolroms et Minerva ne sont pas pris en charge. Le Top N et les listes de compatibilité des émulateurs n'ont pas été repris.

N'utilisez Tiroir que pour des jeux que vous avez le droit de copier.

## Compiler

    go test ./...
    go-winres simply --icon icon.png --manifest gui --product-name Tiroir --file-description Tiroir --product-version 1.0.0 --file-version 1.0.0
    GOOS=windows GOARCH=amd64 go build -trimpath -ldflags "-s -w -H windowsgui" -o Tiroir.exe .

`go-winres` s'installe avec `go install github.com/tc-hib/go-winres@latest`.

Options : `-data DOSSIER`, `-port N`, `-no-open`.
