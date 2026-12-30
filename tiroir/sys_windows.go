package main

import (
	"os"
	"os/exec"
	"path/filepath"
	"syscall"
	"unsafe"
)

var (
	kernel32 = syscall.NewLazyDLL("kernel32.dll")
	user32   = syscall.NewLazyDLL("user32.dll")
	freeProc = kernel32.NewProc("GetDiskFreeSpaceExW")
	msgProc  = user32.NewProc("MessageBoxW")
)

// openWindow utilise Edge en mode application (sans onglets ni barre d'adresse),
// sinon le navigateur par défaut.
func openWindow(u string) error {
	for _, env := range []string{"ProgramFiles(x86)", "ProgramFiles", "LocalAppData"} {
		edge := filepath.Join(os.Getenv(env), `Microsoft\Edge\Application\msedge.exe`)
		if _, err := os.Stat(edge); os.Getenv(env) != "" && err == nil {
			if exec.Command(edge, "--app="+u, "--window-size=1280,860").Start() == nil {
				return nil
			}
		}
	}
	return exec.Command("rundll32", "url.dll,FileProtocolHandler", u).Start()
}

func openPath(p string) error { return exec.Command("explorer", p).Start() }

func showError(msg string) {
	t, _ := syscall.UTF16PtrFromString(msg)
	c, _ := syscall.UTF16PtrFromString("Tiroir")
	msgProc.Call(0, uintptr(unsafe.Pointer(t)), uintptr(unsafe.Pointer(c)), 0x10)
}

func drives() []string {
	out := []string{}
	for c := 'A'; c <= 'Z'; c++ {
		if p := string(c) + `:\`; isDir(p) {
			out = append(out, p)
		}
	}
	return out
}

func freeSpace(dir string) int64 {
	p, err := syscall.UTF16PtrFromString(dir)
	var free uint64
	if dir == "" || err != nil {
		return -1
	}
	if ok, _, _ := freeProc.Call(uintptr(unsafe.Pointer(p)), uintptr(unsafe.Pointer(&free)), 0, 0); ok == 0 {
		return -1
	}
	return int64(free)
}
