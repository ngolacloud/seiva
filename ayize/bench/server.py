"""The inventory contract in Python (stdlib only, a thread per connection): the same
checks per request as the others, for `bench/run.sh`. Not FastAPI/uvicorn."""
import hashlib
import json
import os
import threading
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


def token_key(token):
    return hashlib.sha256(token.encode()).hexdigest()


TOKENS = {token_key("shop-token"): {"inventory.read", "inventory.manage", "orders.read", "orders.manage"}}
LOCK, STOCK, EVENTS = threading.Lock(), {}, []
SECURITY = {
    "X-Content-Type-Options": "nosniff", "X-Frame-Options": "DENY",
    "Content-Security-Policy": "default-src 'none'; frame-ancestors 'none'",
    "Referrer-Policy": "no-referrer", "X-XSS-Protection": "0",
    "Strict-Transport-Security": "max-age=63072000; includeSubDomains",
}
TITLES = {401: "Unauthorized", 403: "Forbidden", 404: "Not Found", 422: "Unprocessable Entity"}


class Refused(Exception):
    def __init__(self, status, kind, detail):
        self.status, self.kind, self.detail = status, kind, detail


def decode(raw, fields):
    try:
        body = json.loads(raw)
    except ValueError as error:
        raise Refused(422, "malformed-json", f"invalid JSON body: {error}")
    for name, kind in fields.items():
        if name not in body or type(body[name]) is not kind:
            raise Refused(422, "malformed-json", f"invalid JSON body: field `{name}`")
    for name in body:
        if name not in fields:
            raise Refused(422, "unknown-field", f"unknown field `{name}` is not accepted")
    return body


def move(raw, sign):
    cmd = decode(raw, {"product_id": str, "qty": int})
    if cmd["qty"] <= 0:
        raise Refused(422, "validation-failed", "quantity must be greater than zero")
    with LOCK:
        have = STOCK.get(cmd["product_id"], 0)
        if sign < 0 and have < cmd["qty"]:
            raise Refused(422, "unprocessable-entity",
                          f"insufficient stock: requested {cmd['qty']}, only {have} available")
        STOCK[cmd["product_id"]] = have + sign * cmd["qty"]
        EVENTS.append(cmd["product_id"])
        return {"product_id": cmd["product_id"], "available": STOCK[cmd["product_id"]]}


def available(raw):
    key = str(decode(raw, {"id": int})["id"])
    with LOCK:
        return {"product_id": key, "available": STOCK.get(key, 0)}


ROUTES = {
    ("GET", "/health/live"): ("", lambda _raw: {"status": "live", "state": "ready"}),
    ("POST", "/v1/inventories/receive"): ("inventory.manage", lambda raw: move(raw, 1)),
    ("POST", "/v1/inventories/reserve"): ("inventory.manage", lambda raw: move(raw, -1)),
    ("POST", "/v1/inventories/available"): ("inventory.read", available),
}


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    disable_nagle_algorithm = True
    wbufsize = -1

    def log_message(self, *_):
        pass

    def serve(self):
        request_id = self.headers.get("X-Request-Id") or uuid.uuid4().hex
        raw = self.rfile.read(int(self.headers.get("Content-Length") or 0))
        try:
            if (self.command, self.path) not in ROUTES:
                raise Refused(404, "not-found", "no such route")
            permission, run = ROUTES[self.command, self.path]
            if permission:
                who = TOKENS.get(token_key((self.headers.get("Authorization") or "").removeprefix("Bearer ")))
                if who is None:
                    raise Refused(401, "credential-rejected", "the presented credential did not authenticate")
                if permission not in who:
                    raise Refused(403, "permission-required", f"permission `{permission}` is required")
            status, kind, body = 200, "application/json", run(raw)
        except Refused as r:
            status, kind = r.status, "application/problem+json"
            body = {"type": f"urn:seiva:{r.kind}", "title": TITLES[r.status], "status": r.status,
                    "detail": r.detail, "instance": self.path, "request_id": request_id}
        data = json.dumps(body, separators=(",", ":")).encode()
        self.send_response(status)
        for name, value in SECURITY.items():
            self.send_header(name, value)
        self.send_header("X-Request-Id", request_id)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    do_GET = do_POST = serve


class Server(ThreadingHTTPServer):
    request_queue_size = 1024
    daemon_threads = True


host, port = os.environ["SHOP_API_ADDR"].split(":")
Server((host, int(port)), Handler).serve_forever()
