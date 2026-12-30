//go:build !windows

package main

import (
	"fmt"
	"os"
	"os/exec"
	"runtime"
	"syscall"
)

func opener() string {
	if runtime.GOOS == "darwin" {
		return "open"
	}
	return "xdg-open"
}

func openWindow(u string) error { return exec.Command(opener(), u).Start() }
func openPath(p string) error   { return exec.Command(opener(), p).Start() }
func showError(msg string)      { fmt.Fprintln(os.Stderr, "Tiroir :", msg) }
func drives() []string          { return []string{"/"} }

func freeSpace(dir string) int64 {
	var st syscall.Statfs_t
	if dir == "" || syscall.Statfs(dir, &st) != nil {
		return -1
	}
	return int64(st.Bavail) * int64(st.Bsize)
}
