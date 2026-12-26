"""Private loopback collector. Expose only POST /v1/reports via a rate-limited TLS proxy."""
import argparse
import contextlib
import http.server
import json
import math
import os
import re
import secrets
import sqlite3
import time
import unicodedata

FIELDS = set("schema contact baud phase expected detected build os brand model problem transport version options steps result settings jog".split())
READS = ("$I", "$$", "$G", "$#", "?")
SETTINGS = set("13 20 21 22 23 30 31 32 110 111 130 131".split())


def unique_fields(pairs):
    values = dict(pairs)
    if len(values) != len(pairs):
        raise ValueError("Duplicate field")
    return values


FIRMWARE = ("auto", "unknown", "1.1f", "1.1h", "grblhal-xyz", "creality-falcon2-pro", "fluidnc-laser")


def valid_contact(c):
    if not isinstance(c, dict) or set(c) != {"email", "first", "last"}:
        return False
    email = c["email"]
    return (isinstance(email, str) and len(email) <= 254
            and re.fullmatch(r"(?!\.)(?!.*\.\.)[a-zA-Z0-9._%+'-]{1,64}(?<!\.)@(?:[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?\.)+[a-zA-Z]{2,63}", email)
            and all(isinstance(c[k], str) and re.fullmatch(r"[^\x00-\x1f\x7f-\x9f\ud800-\udfff]{0,64}", c[k])
                    for k in ("first", "last")))


def valid_label(value):
    return (isinstance(value, str) and len(value) <= 64
            and all(c in " ._+()/-,:×&–—'’" or unicodedata.category(c)[0] in "LMN" for c in value))


def valid_apple(value):
    return (isinstance(value, dict) and set(value) == {"signal", "system", "touch_bar_kvo", "offsets"}
            and value["signal"] in ("SIGILL", "SIGABRT", "SIGSEGV", "SIGBUS", "SIGTRAP", "SIGFPE", "SIGKILL")
            and isinstance(value["system"], str) and re.fullmatch(r"[0-9.]{1,16}", value["system"])
            and type(value["touch_bar_kvo"]) is bool
            and isinstance(value["offsets"], list) and len(value["offsets"]) <= 12
            and all(type(n) is int and 0 <= n <= 4294967295 for n in value["offsets"]))


def valid(p):
    def matches(key, regex):
        return isinstance(p[key], str) and re.fullmatch(regex, p[key]) is not None

    if not isinstance(p, dict) or type(p.get("schema")) is not int or not valid_contact(p.get("contact")):
        return False
    if p["schema"] == 3:
        return (set(p) - {"apple"} == {"schema", "contact", "problem", "phase", "build", "os", "arch"}
                and p["problem"] == "unexpected_exit"
                and p["phase"] in ("startup", "editor", "preview", "preview_close", "shutdown")
                and matches("build", r"[0-9]{1,9}") and matches("os", "windows|macos|linux")
                and p["arch"] in ("aarch64", "x86_64")
                and ("apple" not in p or (p["os"] == "macos" and valid_apple(p["apple"]))))

    return (set(p) == FIELDS and p["schema"] == 2
            and p["expected"] in FIRMWARE and p["detected"] in FIRMWARE + (None,)
            and p["phase"] in READS + ("$CD", "$N", "$SPINDLESH", None)
            and type(p["baud"]) is int and 0 <= p["baud"] <= 4294967295
            and matches("build", r"[0-9]{1,9}") and matches("os", "windows|macos|linux")
            and all(valid_label(p[k]) for k in ("brand", "model"))
            and matches("problem", "[a-z_]{1,48}") and matches("transport", "virtual|serial")
            and matches("version", r"[0-9a-z.]{0,24}") and matches("options", "[a-zA-Z0-9,]{0,40}")
            and matches("result", "read_only_complete|interrupted|initial")
            and matches("jog", "none|confirmed|different|unsure|interrupted")
            and isinstance(p["steps"], list) and len(p["steps"]) <= 16
            and all(step in READS for step in p["steps"])
            and isinstance(p["settings"], dict) and set(p["settings"]) <= SETTINGS
            and all(type(v) in (float, int) and math.isfinite(v) and abs(v) <= 1000000
                    for v in p["settings"].values()))


def cleanup(path):
    with contextlib.closing(sqlite3.connect(path)) as db, db:
        db.execute("PRAGMA secure_delete=ON")
        db.execute("CREATE TABLE IF NOT EXISTS reports(id TEXT PRIMARY KEY, created INTEGER, payload TEXT)")
        db.execute("CREATE TABLE IF NOT EXISTS report_contacts(id TEXT PRIMARY KEY, email TEXT, first TEXT, last TEXT)")
        db.execute("DELETE FROM reports WHERE created < ?", (int(time.time()) - 30 * 86400,))
        db.execute("DELETE FROM report_contacts WHERE id NOT IN (SELECT id FROM reports)")


class Handler(http.server.BaseHTTPRequestHandler):
    timeout = 4

    def log_message(self, *args):
        pass

    def do_POST(self):
        if self.path != "/v1/reports":
            return self.send_error(404)
        if (self.headers.get_content_type() != "application/json" or "Transfer-Encoding" in self.headers
                or len(self.headers.get_all("Content-Length", [])) != 1):
            return self.send_error(400)
        try:
            n = int(self.headers["Content-Length"])
            if not 0 < n <= 8192:
                return self.send_error(413)
            data = self.rfile.read(n)
            p = json.loads(data.decode("utf-8"), object_pairs_hook=unique_fields)
            if len(data) != n or not valid(p):
                return self.send_error(400)
        except (ValueError, RecursionError, OverflowError):
            return self.send_error(400)
        receipt = secrets.token_hex(12)
        try:
            with contextlib.closing(sqlite3.connect(self.server.path, timeout=1)) as db, db:
                if db.execute("SELECT COUNT(*) FROM reports").fetchone()[0] >= 10000:
                    return self.send_error(503)
                now = int(time.time())
                contact = p.pop("contact")
                email = contact["email"].lower()
                if db.execute("SELECT COUNT(*) FROM reports JOIN report_contacts USING(id) "
                              "WHERE email=? AND created>=?", (email, now-600)).fetchone()[0] >= 3:
                    return self.send_error(429)
                if db.execute("SELECT COUNT(*) FROM reports WHERE created>=?", (now-60,)).fetchone()[0] >= 30:
                    return self.send_error(429)
                db.execute("INSERT INTO reports VALUES(?,?,?)", (receipt, now, json.dumps(p, ensure_ascii=False)))
                db.execute("INSERT INTO report_contacts VALUES(?,?,?,?)", (receipt, email, contact["first"], contact["last"]))
        except sqlite3.Error:
            return self.send_error(503)
        self.send_response(201)
        self.send_header("Content-Type", "application/json")
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(json.dumps(dict(receipt=receipt)).encode())


class Collector(http.server.HTTPServer):
    def service_actions(self):
        if time.monotonic() >= self.next_cleanup:
            cleanup(self.path)
            self.next_cleanup = time.monotonic() + 3600


def server(path, port):
    cleanup(path)
    httpd = Collector(("127.0.0.1", port), Handler)
    httpd.path = path
    httpd.next_cleanup = time.monotonic() + 3600
    return httpd


if __name__ == "__main__":
    os.umask(0o077)
    parser = argparse.ArgumentParser()
    parser.add_argument("database")
    parser.add_argument("--port", type=int, default=18736)
    args = parser.parse_args()
    with server(args.database, args.port) as httpd:
        httpd.serve_forever()
