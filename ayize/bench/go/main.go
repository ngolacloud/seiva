// The inventory contract in plain Go (net/http, stdlib only): the same checks per
// request as the Ayize and Rust services, for `bench/run.sh`.
package main

import (
	"crypto/rand"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"net/http"
	"os"
	"strings"
	"sync"
)

type principal struct{ permissions map[string]bool }

type stock struct {
	sync.Mutex
	rows   map[string]uint64
	events int
}

type movement struct {
	ProductID *string `json:"product_id"`
	Qty       *uint64 `json:"qty"`
}

type query struct {
	ID *uint64 `json:"id"`
}

func tokenKey(t string) string { s := sha256.Sum256([]byte(t)); return hex.EncodeToString(s[:]) }

var tokens = map[string]principal{tokenKey("shop-token"): {map[string]bool{
	"inventory.read": true, "inventory.manage": true, "orders.read": true, "orders.manage": true}}}

func send(w http.ResponseWriter, status int, kind string, body any) {
	w.Header().Set("Content-Type", kind)
	w.WriteHeader(status)
	json.NewEncoder(w).Encode(body)
}

func problem(w http.ResponseWriter, r *http.Request, status int, kind, detail string) {
	send(w, status, "application/problem+json", map[string]any{
		"type": "urn:seiva:" + kind, "title": http.StatusText(status), "status": status, "detail": detail,
		"instance": r.URL.Path, "request_id": w.Header().Get("X-Request-Id")})
}

func decode(r *http.Request, into any) error {
	d := json.NewDecoder(r.Body)
	d.DisallowUnknownFields()
	return d.Decode(into)
}

func edge(permission string, next http.HandlerFunc) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		id := r.Header.Get("X-Request-Id")
		if id == "" {
			var b [16]byte
			rand.Read(b[:])
			id = hex.EncodeToString(b[:])
		}
		h := w.Header()
		h.Set("X-Request-Id", id)
		h.Set("X-Content-Type-Options", "nosniff")
		h.Set("X-Frame-Options", "DENY")
		h.Set("Content-Security-Policy", "default-src 'none'; frame-ancestors 'none'")
		h.Set("Referrer-Policy", "no-referrer")
		h.Set("Strict-Transport-Security", "max-age=63072000; includeSubDomains")
		h.Set("X-XSS-Protection", "0")
		if permission != "" {
			token, _ := strings.CutPrefix(r.Header.Get("Authorization"), "Bearer ")
			who, ok := tokens[tokenKey(token)]
			if !ok {
				problem(w, r, 401, "credential-rejected", "the presented credential did not authenticate")
				return
			}
			if !who.permissions[permission] {
				problem(w, r, 403, "permission-required", "permission `"+permission+"` is required")
				return
			}
		}
		next(w, r)
	}
}

func main() {
	s := &stock{rows: map[string]uint64{}}
	move := func(apply func(have, qty uint64) (uint64, string)) http.HandlerFunc {
		return func(w http.ResponseWriter, r *http.Request) {
			var m movement
			if err := decode(r, &m); err != nil || m.ProductID == nil || m.Qty == nil {
				problem(w, r, 422, "malformed-json", fmt.Sprint("invalid JSON body: ", err))
				return
			}
			if *m.Qty == 0 {
				problem(w, r, 422, "validation-failed", "quantity must be greater than zero")
				return
			}
			s.Lock()
			left, why := apply(s.rows[*m.ProductID], *m.Qty)
			if why == "" {
				s.rows[*m.ProductID] = left
				s.events++
			}
			s.Unlock()
			if why != "" {
				problem(w, r, 422, "unprocessable-entity", why)
				return
			}
			send(w, 200, "application/json", map[string]any{"product_id": *m.ProductID, "available": left})
		}
	}
	mux := http.NewServeMux()
	mux.HandleFunc("GET /health/live", edge("", func(w http.ResponseWriter, _ *http.Request) {
		send(w, 200, "application/json", map[string]string{"status": "live", "state": "ready"})
	}))
	mux.HandleFunc("POST /v1/inventories/receive", edge("inventory.manage", move(func(have, qty uint64) (uint64, string) { return have + qty, "" })))
	mux.HandleFunc("POST /v1/inventories/reserve", edge("inventory.manage", move(func(have, qty uint64) (uint64, string) {
		if have < qty {
			return have, fmt.Sprintf("insufficient stock: requested %d, only %d available", qty, have)
		}
		return have - qty, ""
	})))
	mux.HandleFunc("POST /v1/inventories/available", edge("inventory.read", func(w http.ResponseWriter, r *http.Request) {
		var q query
		if err := decode(r, &q); err != nil || q.ID == nil {
			problem(w, r, 422, "malformed-json", fmt.Sprint("invalid JSON body: ", err))
			return
		}
		key := fmt.Sprint(*q.ID)
		s.Lock()
		have := s.rows[key]
		s.Unlock()
		send(w, 200, "application/json", map[string]any{"product_id": key, "available": have})
	}))
	panic(http.ListenAndServe(os.Getenv("SHOP_API_ADDR"), mux))
}
