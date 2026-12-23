#!/usr/bin/env python3
"""Black-box parity: sends the SAME requests to the Rust and the Ayize service and
compares status, contract headers and JSON body.

    python3 parity/check.py <rust-base-url> <ayize-base-url>

Both must be freshly started, the Ayize one with SHOP_API_RELAY=off (the Rust binary
does not run its relay). A difference is a failure unless it is listed in KNOWN, and a
KNOWN entry that stops differing is a failure too, so the list cannot rot.
"""
import json
import re
import sys
import urllib.error
import urllib.request

AUTH = {"Authorization": "Bearer shop-token"}
RECV, RESV, AVAIL = (f"/v1/inventories/{x}" for x in ("receive", "reserve", "available"))
PLACE = "/v1/orders/place"
HEADERS = [
    "content-type", "www-authenticate", "allow", "x-content-type-options", "x-frame-options",
    "content-security-policy", "referrer-policy", "strict-transport-security", "x-xss-protection",
]


def order(customer="ana", qty=2, **extra):
    return {"customer": customer, "lines": [{"product_id": "7", "qty": qty, **extra}]}


# (name, method, path, headers, body)
CASES = [
    ("live", "GET", "/health/live", {}, None),
    ("ready", "GET", "/health/ready", {}, None),
    ("no credential", "POST", RECV, {}, {}),
    ("bad credential", "POST", RECV, {"Authorization": "Bearer nope"}, {}),
    ("basic scheme", "POST", RECV, {"Authorization": "Basic eDp5"}, {}),
    ("lowercase scheme", "GET", "/v1/orders", {"Authorization": "bearer shop-token"}, None),
    ("receive", "POST", RECV, AUTH, {"product_id": "7", "qty": 10}),
    ("receive numeric id", "POST", RECV, AUTH, {"product_id": 7, "qty": 1}),
    ("receive leading zeros", "POST", RECV, AUTH, {"product_id": "007", "qty": 1}),
    ("receive zero", "POST", RECV, AUTH, {"product_id": "7", "qty": 0}),
    ("receive negative", "POST", RECV, AUTH, {"product_id": "7", "qty": -1}),
    ("receive float", "POST", RECV, AUTH, {"product_id": "7", "qty": 1.5}),
    ("receive qty as text", "POST", RECV, AUTH, {"product_id": "7", "qty": "1"}),
    ("receive qty 'integer'", "POST", RECV, AUTH, {"product_id": "7", "qty": "integer"}),
    ("receive qty null", "POST", RECV, AUTH, {"product_id": "7", "qty": None}),
    ("receive bad id", "POST", RECV, AUTH, {"product_id": "x", "qty": 1}),
    ("receive empty id", "POST", RECV, AUTH, {"product_id": "", "qty": 1}),
    ("receive u128 max", "POST", RECV, AUTH, {"product_id": str(2**128 - 1), "qty": 1}),
    ("receive u128 overflow", "POST", RECV, AUTH, {"product_id": str(2**128), "qty": 1}),
    ("receive missing field", "POST", RECV, AUTH, {"product_id": "7"}),
    ("receive unknown field", "POST", RECV, AUTH, {"product_id": "7", "qty": 1, "admin": True}),
    ("body is a list", "POST", RECV, AUTH, []),
    ("body is not JSON", "POST", RECV, AUTH, b"{bad"),
    ("body is empty", "POST", RECV, AUTH, b""),
    ("body is not UTF-8", "POST", RECV, AUTH, b"\xff\xfe"),
    ("duplicate field", "POST", RECV, AUTH, b'{"product_id":"10","qty":1,"qty":2}'),
    ("qty above i64", "POST", RECV, AUTH, b'{"product_id":"9","qty":9223372036854775808}'),
    ("reserve too much", "POST", RESV, AUTH, {"product_id": "7", "qty": 99}),
    ("reserve unknown product", "POST", RESV, AUTH, {"product_id": "8", "qty": 1}),
    ("reserve", "POST", RESV, AUTH, {"product_id": "7", "qty": 4}),
    ("available", "POST", AVAIL, AUTH, {"id": 7}),
    ("available unknown", "POST", AVAIL, AUTH, {"id": 12345}),
    ("available id as text", "POST", AVAIL, AUTH, {"id": "7"}),
    ("place", "POST", PLACE, AUTH, order()),
    ("place with key", "POST", PLACE, {**AUTH, "Idempotency-Key": "k1"}, order()),
    ("place replayed", "POST", PLACE, {**AUTH, "Idempotency-Key": "k1"}, order()),
    ("place key reused", "POST", PLACE, {**AUTH, "Idempotency-Key": "k1"}, order("rui")),
    ("place invalid key", "POST", PLACE, {**AUTH, "Idempotency-Key": "a b"}, order("rui")),
    ("place blank customer", "POST", PLACE, AUTH, {"customer": " ", "lines": []}),
    ("place no lines", "POST", PLACE, AUTH, {"customer": "a", "lines": []}),
    ("place zero line", "POST", PLACE, AUTH, order(qty=0)),
    ("place unknown nested", "POST", PLACE, AUTH, order(x=1)),
    ("place unicode", "POST", PLACE, AUTH, order("Conceição 🌍 \"q\" \\ \n")),
    ("list", "GET", "/v1/orders", AUTH, None),
    ("get missing", "GET", "/v1/orders/99", AUTH, None),
    ("get bad id", "GET", "/v1/orders/abc", AUTH, None),
    ("get no credential", "GET", "/v1/orders/99", {}, None),
    ("unknown path", "GET", "/nope", {}, None),
    ("unknown nested path", "GET", "/v1/orders/1/2", AUTH, None),
    ("wrong verb", "DELETE", "/v1/orders", AUTH, None),
    ("head", "HEAD", "/v1/orders", AUTH, None),
]

# Differences that come from the language or its stdlib, each with its reason.
KNOWN = json.load(open(__file__.replace("check.py", "known.json")))


def call(base, method, path, headers, body):
    data = body if isinstance(body, bytes) or body is None else json.dumps(body).encode()
    req = urllib.request.Request(base + path, data=data, method=method, headers=dict(headers))
    if data is not None:
        req.add_header("Content-Type", "application/json")
    try:
        res = urllib.request.urlopen(req, timeout=10)
    except urllib.error.HTTPError as error:
        res = error
    raw = res.read().decode()
    try:
        parsed = json.loads(raw)
    except ValueError:
        parsed = raw
    return res.status, {k.lower(): v for k, v in res.headers.items()}, parsed


class Ids:
    """Order ids are minted from the clock: compare them by order of appearance."""

    def __init__(self):
        self.seen = {}

    def clean(self, v):
        if isinstance(v, list):
            return [self.clean(x) for x in v]
        if isinstance(v, dict):
            out = {k: self.clean(x) for k, x in v.items()}
            if "id" in v and "status" in v:
                out["id"] = self.seen.setdefault(v["id"], f"order#{len(self.seen)}")
            if "request_id" in v:
                out["request_id"] = "<id>"
            if isinstance(out.get("detail"), str):
                # serde says where it stopped; the Ayize decoder works on a parsed value.
                out["detail"] = re.sub(r" at line \d+ column \d+$", "", out["detail"])
            return out
        return v


def observe(base, ids, case):
    _, method, path, headers, body = case
    status, got, parsed = call(base, method, path, headers, body)
    problem = isinstance(parsed, dict) and "request_id" in parsed
    return {
        "status": status,
        **{h: got.get(h) for h in HEADERS},
        "x-request-id": "present" if got.get("x-request-id") else "absent",
        "request-id-matches": (parsed["request_id"] == got.get("x-request-id")) if problem else None,
        "body": ids.clean(parsed),
    }


def main():
    rust, ayize = sys.argv[1:3]
    a_ids, b_ids = Ids(), Ids()
    failed = known = 0
    for case in CASES:
        name = case[0]
        want, got = observe(rust, a_ids, case), observe(ayize, b_ids, case)
        diff = {k: (want[k], got[k]) for k in want if want[k] != got[k]}
        allowed = KNOWN.get(name)
        if allowed and sorted(diff) == sorted(allowed["differs"]):
            known += 1
            print(f"known {name}: {allowed['why']}")
        elif diff or allowed:
            failed += 1
            print(f"FAIL  {name}")
            for key, (w, g) in diff.items():
                print(f"        {key}\n          rust : {w!r}\n          ayize: {g!r}")
            if allowed and not diff:
                print("        listed in known.json but no longer differs")
        else:
            print(f"ok    {name}")

    want = call(rust, "GET", "/openapi.json", {}, None)[2]
    got = call(ayize, "GET", "/openapi.json", {}, None)[2]
    # The Rust binary also links catalog, payments and notifications.
    want["paths"] = {p: v for p, v in want["paths"].items() if p.startswith(("/v1/inventories", "/v1/orders"))}
    # The product name is the one intended difference; anything else in `info` must match.
    want["info"]["title"] = "Ondjango service"
    if want == got:
        print(f"ok    openapi.json ({len(got['paths'])} paths, identical)")
    else:
        failed += 1
        print("FAIL  openapi.json")
        for path in sorted(set(want["paths"]) | set(got["paths"])):
            w, g = want["paths"].get(path), got["paths"].get(path)
            if w != g:
                print(f"        {path}\n          rust : {json.dumps(w)}\n          ayize: {json.dumps(g)}")
        for key in ("openapi", "info", "components"):
            if want.get(key) != got.get(key):
                print(f"        {key}: {want.get(key)} != {got.get(key)}")

    total = len(CASES) + 1
    print(f"\n{total} checks: {total - failed - known} identical, {known} known differences, {failed} failed")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
