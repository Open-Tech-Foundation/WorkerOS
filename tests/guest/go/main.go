// Goroutines, channels, timers, garbage collection, signals, files and processes.
package main

import (
	"bytes"
	"fmt"
	"os"
	"os/exec"
	"os/signal"
	"runtime"
	"sort"
	"strings"
	"sync"
	"syscall"
	"time"
)

func primes(n int) int {
	ch := make(chan int)
	go func(out chan int) {
		for i := 2; ; i++ {
			out <- i
		}
	}(ch)
	p := 0
	for i := 0; i < n; i++ {
		p = <-ch
		next := make(chan int)
		go func(in, out chan int, p int) {
			for v := range in {
				if v%p != 0 {
					out <- v
				}
			}
		}(ch, next, p)
		ch = next
	}
	return p
}

func main() {
	if len(os.Args) > 1 && os.Args[1] == "child" {
		fmt.Println("child got", os.Args[2])
		os.Exit(4)
	}
	fmt.Println(runtime.GOOS, "prime", primes(50))

	var wg sync.WaitGroup
	var mu sync.Mutex
	words := map[string]int{}
	for i := 0; i < 200; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			b := bytes.Repeat([]byte{byte('a' + i%3)}, 10000)
			mu.Lock()
			words[string(b[:2])] += len(b)
			mu.Unlock()
		}()
	}
	wg.Wait()
	runtime.GC()
	keys := []string{}
	for k, v := range words {
		keys = append(keys, fmt.Sprint(k, v))
	}
	sort.Strings(keys)
	fmt.Println(strings.Join(keys, " "))

	start := time.Now()
	select {
	case <-time.After(30 * time.Millisecond):
		fmt.Println("timer", time.Since(start) >= 30*time.Millisecond)
	case <-make(chan int):
	}
	// A busy goroutine must not stop the others.
	stop := false
	go func() {
		for !stop {
		}
	}()
	time.Sleep(20 * time.Millisecond)
	fmt.Println("preempted")

	func() {
		defer func() { fmt.Println("recovered:", recover()) }()
		var p *int
		*p = 1
	}()

	sig := make(chan os.Signal, 1)
	signal.Notify(sig, syscall.SIGUSR1)
	syscall.Kill(os.Getpid(), syscall.SIGUSR1)
	fmt.Println("signal:", <-sig)

	self, _ := os.Executable()
	out, err := exec.Command(self, "child", "hi").CombinedOutput()
	fmt.Printf("%q %v\n", out, err)
	os.WriteFile("go.txt", []byte("data"), 0600)
	info, _ := os.Stat("go.txt")
	fmt.Println(info.Mode(), info.Size(), os.Remove("go.txt"))
}
