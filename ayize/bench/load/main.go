// Closed-loop HTTP load: C keep-alive connections, each sending the next request when
// the previous answer arrives. Prints requests/s and latency percentiles.
package main

import (
	"flag"
	"fmt"
	"io"
	"net/http"
	"os"
	"slices"
	"strings"
	"sync"
	"time"
)

func main() {
	url := flag.String("url", "", "base url")
	path := flag.String("path", "/health/live", "path")
	body := flag.String("body", "", "POST body; %d becomes the connection number")
	conns := flag.Int("c", 32, "connections")
	secs := flag.Float64("d", 5, "seconds")
	flag.Parse()

	client := &http.Client{Transport: &http.Transport{MaxIdleConnsPerHost: *conns, MaxConnsPerHost: *conns}}
	warm := time.Now().Add(time.Second)
	end := warm.Add(time.Duration(*secs * float64(time.Second)))
	var mu sync.Mutex
	var all []time.Duration
	bad := 0
	var wg sync.WaitGroup
	for i := range *conns {
		wg.Go(func() {
			payload := strings.ReplaceAll(*body, "%d", fmt.Sprint(i+1))
			var mine []time.Duration
			failed := 0
			for {
				start := time.Now()
				if start.After(end) {
					break
				}
				method := "GET"
				if payload != "" {
					method = "POST"
				}
				req, _ := http.NewRequest(method, *url+*path, strings.NewReader(payload))
				req.Header.Set("Authorization", "Bearer shop-token")
				req.Header.Set("Content-Type", "application/json")
				res, err := client.Do(req)
				if err == nil {
					io.Copy(io.Discard, res.Body)
					res.Body.Close()
				}
				if start.Before(warm) {
					continue
				}
				if err != nil || res.StatusCode != 200 {
					failed++
				} else {
					mine = append(mine, time.Since(start))
				}
			}
			mu.Lock()
			all = append(all, mine...)
			bad += failed
			mu.Unlock()
		})
	}
	wg.Wait()
	if len(all) == 0 {
		fmt.Println("no successful request; failed:", bad)
		os.Exit(1)
	}
	slices.Sort(all)
	p := func(q float64) float64 { return float64(all[int(q*float64(len(all)-1))].Microseconds()) / 1000 }
	fmt.Printf("%9.0f req/s  p50 %7.2f ms  p99 %7.2f ms  failed %d\n", float64(len(all)) / *secs, p(.5), p(.99), bad)
}
