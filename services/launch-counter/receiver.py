"""Loopback experiment only. No raw event storage or access logs."""
from http.server import BaseHTTPRequestHandler, HTTPServer
import sqlite3
import time

# Only versions shipped in this synthetic experiment. No arbitrary dimensions.
VERSION = b"0.4.1"


def increment(db, day):
    with db:
        db.execute("DELETE FROM totals WHERE day < ?", (day - 89,))
        db.execute("""INSERT INTO totals VALUES (?, ?, 1)
                      ON CONFLICT(day, version) DO UPDATE SET launches=launches+1""",
                   (day, VERSION.decode("ascii")))


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        self.connection.settimeout(2)
        valid = (self.path == "/v1/launch"
                 and self.headers.get_all("Content-Type") == ["text/plain"]
                 and self.headers.get_all("Content-Length") == [str(len(VERSION))]
                 and not any(k in self.headers for k in
                             ("Cookie", "Authorization", "Transfer-Encoding", "Content-Encoding"))
                 and self.rfile.read(len(VERSION)) == VERSION)
        if valid:
            increment(self.server.db, int(time.time()) // 86400)
        self.send_response_only(204 if valid else 400)
        self.end_headers()


class Counter(HTTPServer):
    def __init__(self, path, port=18741):
        super().__init__(("127.0.0.1", port), Handler)
        self.db = sqlite3.connect(path)
        self.db.execute("""CREATE TABLE IF NOT EXISTS totals(
            day INTEGER, version TEXT, launches INTEGER, PRIMARY KEY(day, version))""")

    def handle_error(self, request, client_address):
        pass  # Never emit client addresses, including malformed requests.

    def server_close(self):
        if hasattr(self, "db"):
            self.db.close()
        super().server_close()


if __name__ == "__main__":
    with Counter("synthetic.sqlite") as counter:
        counter.serve_forever()
