// Tiroir trie une collection de jeux et télécharge ou copie ceux que l'on choisit.
package main

import (
	"context"
	"flag"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"time"
)

func writable(dir string) bool {
	f, err := os.CreateTemp(dir, ".tiroir-*")
	if err != nil {
		return false
	}
	f.Close()
	os.Remove(f.Name())
	return true
}

// dataDir préfère le dossier de l'application, sinon le profil de l'utilisateur.
func dataDir() string {
	exe, err := os.Executable()
	if err == nil && writable(filepath.Dir(exe)) {
		return filepath.Dir(exe)
	}
	base, _ := os.UserConfigDir()
	dir := filepath.Join(base, "Tiroir")
	os.MkdirAll(dir, 0o755)
	if err == nil {
		for _, n := range []string{groupsFile, datFile, oldSettings} {
			if _, e := os.Stat(filepath.Join(dir, n)); os.IsNotExist(e) {
				if b, e := os.ReadFile(filepath.Join(filepath.Dir(exe), n)); e == nil {
					os.WriteFile(filepath.Join(dir, n), b, 0o600)
				}
			}
		}
	}
	return dir
}

// alreadyRunning rend l'adresse d'une instance ouverte sur les mêmes données.
func alreadyRunning(lock string) string {
	b, err := os.ReadFile(lock)
	host := strings.TrimSpace(string(b))
	if err != nil || !strings.HasPrefix(host, "127.0.0.1:") {
		return ""
	}
	c := http.Client{Timeout: time.Second, Transport: &http.Transport{Proxy: nil}}
	res, err := c.Get("http://" + host + "/ping")
	if err != nil {
		return ""
	}
	defer res.Body.Close()
	body, _ := io.ReadAll(io.LimitReader(res.Body, 16))
	if string(body) != "tiroir" {
		return ""
	}
	return "http://" + host + "/"
}

func run() error {
	dir := flag.String("data", "", "dossier des réglages et des groupes")
	port := flag.Int("port", 0, "port local (0 : automatique)")
	noOpen := flag.Bool("no-open", false, "ne pas ouvrir la fenêtre, ni quitter quand elle se ferme")
	flag.Parse()
	if *dir == "" {
		*dir = dataDir()
	}
	lock := filepath.Join(*dir, "Tiroir.lock")
	if u := alreadyRunning(lock); u != "" {
		return openWindow(u)
	}
	store, err := openStore(*dir)
	if err != nil {
		return err
	}
	l, err := net.Listen("tcp", fmt.Sprintf("127.0.0.1:%d", *port))
	if err != nil {
		return err
	}
	s := newServer(store)
	s.host = l.Addr().String()
	os.WriteFile(lock, []byte(s.host), 0o600)
	defer os.Remove(lock)
	go http.Serve(l, s.routes())
	u := "http://" + s.host + "/"
	if *noOpen {
		fmt.Println(u)
		select {}
	}
	if err := openWindow(u); err != nil {
		return fmt.Errorf("impossible d'ouvrir la fenêtre, allez sur %s", u)
	}
	s.waitIdle(context.Background(), 20*time.Second)
	return nil
}

func main() {
	if err := run(); err != nil {
		showError(err.Error())
		os.Exit(1)
	}
}
