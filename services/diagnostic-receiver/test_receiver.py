import http.client
import json
import sqlite3
import tempfile
import threading
import unittest
from pathlib import Path
import receiver

class ReceiverTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name) / "reports.db"
        self.server = receiver.server(self.path, 0)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        self.payload = dict(schema=2, contact=dict(email="test@example.org",first="",last=""),
                            expected="auto",detected=None,phase="$I",baud=115200,build="836", os="macos", brand="Synthetic", model="Test",
                            problem="missing_capacity", transport="virtual", version="1.3a.202506201830",
                            options="PHBW", steps=["$I", "$$", "$G", "$#", "?"], result="read_only_complete",
                            settings={"32":1}, jog="none")

    def send(self, **fields):
        c = http.client.HTTPConnection(*self.server.server_address, timeout=3)
        c.request("POST", "/v1/reports", json.dumps(self.payload | fields), {"Content-Type":"application/json"})
        r = c.getresponse()
        data = r.read()
        c.close()
        return r.status, data

    def test_device_labels(self):
        for label in ["", "TTS-20 Pro", "Laser 10W (rev. 2)", "XY/AB", "Laser 10W, rev. 2",
                      "400×400", "A & B", "Modello: XY", "20W – Pro", "雷射 e\u0301", "𐐀"*64]:
            self.assertTrue(receiver.valid(self.payload | dict(model=label, brand=label)))
        for bad in ["<A>", "a@b", "A\n", "a\u202e", "𐐀"*65]:
            for key in ("brand", "model"):
                self.assertEqual(self.send(**{key:bad})[0],400)

    def test_crash(self):
        self.payload = dict(schema=3, contact=self.payload["contact"], problem="unexpected_exit",
                            phase="preview_close", build="840", os="macos", arch="x86_64")
        apple = dict(signal="SIGILL",system="15.7",touch_bar_kvo=True,offsets=[12])
        for bad in [dict(raw="private"), dict(apple=None), dict(arch="other"), dict(phase="unknown"),
                    dict(apple=apple, os="linux"), dict(apple=apple | dict(raw="private")),
                    dict(apple=apple | dict(offsets=[True])), dict(apple=apple | dict(offsets=[1]*13)),
                    dict(apple=apple | dict(offsets=[2**32])), dict(apple=apple | dict(system="private"))]:
            self.assertEqual(self.send(**bad)[0],400)
        for fields in [dict(apple=apple),dict(os="windows"),dict(os="linux")]:
            self.assertEqual(self.send(**fields)[0],201)
        with sqlite3.connect(self.path) as db:
            for row in db.execute("select payload from reports"):
                self.assertNotIn("contact",json.loads(row[0]))

    def test_receipt(self):
        status, body = self.send()
        self.assertEqual(status, 201)
        with sqlite3.connect(self.path) as db:
            row = db.execute("select payload from reports where id=?", (json.loads(body)["receipt"],)).fetchone()
            self.assertEqual(json.loads(row[0]), {k:v for k,v in self.payload.items() if k!="contact"})
            self.assertEqual(db.execute("SELECT email FROM report_contacts").fetchone()[0],"test@example.org")

    def test_limit(self):
        for _ in range(3):
            self.assertEqual(self.send()[0],201)
        self.assertEqual(self.send(contact=dict(email="TEST@example.org",first="",last=""))[0],429)
        self.assertEqual(self.send(contact=dict(email="bad",first="",last=""))[0],400)

    def test_filters(self):
        for fields in [dict(trace="private"),dict(model="a"*65),dict(steps=["G1"]),dict(settings={"987":1}),dict(settings={"32":True}),dict(brand="a\nb"),dict(options="SSID=home"),dict(schema=True)]:
            self.assertEqual(self.send(**fields)[0],400)
        self.assertEqual(self.send(model='a'*9000)[0],413)

    def test_expiry(self):
        self.send()
        with sqlite3.connect(self.path) as db:
            db.execute("update reports set created=1")
        receiver.cleanup(self.path)
        with sqlite3.connect(self.path) as db:
            self.assertEqual(db.execute("select count(*) from reports").fetchone()[0],0)
            self.assertEqual(db.execute("select count(*) from report_contacts").fetchone()[0],0)

    def test_receipt_is_not_a_download_url(self):
        _, body = self.send()
        c = http.client.HTTPConnection(*self.server.server_address, timeout=3)
        c.request("GET", "/v1/reports/" + json.loads(body)["receipt"])
        r = c.getresponse()
        self.assertNotEqual(r.status, 200)
        self.assertNotIn(b"Synthetic", r.read())
        c.close()

    def test_bad_requests_do_not_store_data(self):
        for path, content_type, payload in [
                ("/other", "application/json", "{}"),
                ("/v1/reports", "text/plain", json.dumps(self.payload)),
                ("/v1/reports", "application/json", "[]"),
                ("/v1/reports", "application/json", json.dumps(self.payload | dict(notes="raw"))),
                ("/v1/reports", "application/json", json.dumps(self.payload | dict(settings={"30":float('inf')}))),
                ("/v1/reports", "application/json", '{"schema":2,"schema":1,' + json.dumps(self.payload)[1:])]:
            c = http.client.HTTPConnection(*self.server.server_address, timeout=3)
            c.request("POST", path, payload, {"Content-Type":content_type})
            r = c.getresponse()
            self.assertIn(r.status, [400, 404])
            r.read()
            c.close()
        with sqlite3.connect(self.path) as db:
            self.assertEqual(db.execute("select count(*) from reports").fetchone()[0],0)
            self.assertEqual(db.execute("select count(*) from report_contacts").fetchone()[0],0)
