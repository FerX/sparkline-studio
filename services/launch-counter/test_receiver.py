import concurrent.futures
import contextlib
import http.client
import io
import tempfile
import unittest
from receiver import Counter, increment


class LaunchTest(unittest.TestCase):
    def test_http(self):
        with tempfile.TemporaryDirectory() as d, contextlib.redirect_stderr(io.StringIO()) as log:
            path = d + "/test.db"
            with Counter(path, 0) as server:
                def post(body=b"0.4.1", route="/v1/launch", **headers):
                    client = http.client.HTTPConnection(*server.server_address, timeout=6)
                    try:
                        client.request("POST", route, body, {"Content-Type": "text/plain", **headers})
                        return client.getresponse().status
                    finally:
                        client.close()

                def check():
                    self.assertEqual(post(b"{}"), 400)
                    self.assertEqual(post(b"0.4.9"), 400)
                    self.assertEqual(post(Cookie="id=1"), 400)
                    self.assertEqual(post(route="/v1/launch?id=2"), 400)
                    self.assertEqual(post(b'{"project":"test"}'), 400)
                    with concurrent.futures.ThreadPoolExecutor(4) as pool:
                        self.assertEqual(list(pool.map(lambda _: post(), range(16))), [204]*16)

                with concurrent.futures.ThreadPoolExecutor(1) as pool:
                    task = pool.submit(check)
                    server.timeout = 0.1
                    while not task.done():
                        server.handle_request()
                    task.result()
                db = server.db
                self.assertEqual(db.execute("SELECT version, launches FROM totals").fetchall(), [("0.4.1",16)])
                self.assertEqual([x[1] for x in db.execute("PRAGMA table_info(totals)")], ["day","version","launches"])
                day = db.execute("SELECT day FROM totals").fetchone()[0]
                increment(db, day+89)
                increment(db, day+90)
                self.assertEqual(db.execute("SELECT sum(launches) FROM totals").fetchone(), (2,))
            self.assertEqual(log.getvalue(), "")
