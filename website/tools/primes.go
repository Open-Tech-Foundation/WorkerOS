// The first primes, found by a chain of goroutines. A normal Go program, built
// with the normal Go compiler for arm64.
package main

import (
	"fmt"
	"os"
	"strconv"
)

func filter(in <-chan int, out chan<- int, prime int) {
	for n := range in {
		if n%prime != 0 {
			out <- n
		}
	}
}

func main() {
	count := 10
	if len(os.Args) > 1 {
		n, err := strconv.Atoi(os.Args[1])
		if err != nil || n < 1 || n > 1000 {
			fmt.Fprintln(os.Stderr, "usage: primes [1-1000]")
			os.Exit(2)
		}
		count = n
	}
	first := make(chan int)
	go func() {
		for n := 2; ; n++ {
			first <- n
		}
	}()
	in := first
	for range count {
		prime := <-in
		fmt.Println(prime)
		out := make(chan int)
		go filter(in, out, prime)
		in = out
	}
}
