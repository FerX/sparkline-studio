"""Offline transcript tests. Run with python3 -B tests/test_nova_controller.py -v."""
import base64
import json
import unittest

from nova_controller import MAX_JOB, MAX_LINE, Nova


def payload(reply, tag):
    prefix, actual, data = reply.split()
    assert (prefix, actual) == (b"FF", tag)
    return json.loads(base64.b64decode(data, validate=True))


class NovaTests(unittest.TestCase):
    def test_initial_queries(self):
        peer = Nova()
        info = payload(peer.feed(b"FF F1\n"), b"F1")
        self.assertEqual(info["data"]["toocaaNova"]["SN"], "SIM-ONLY")
        self.assertEqual(peer.feed(b"FF R8\n"), b"FF ER 0\r\n")
        status = payload(peer.feed(b"FF F2\n"), b"F2")
        self.assertEqual(status["alarm"], "NONE")
        self.assertEqual(status["grblState"], 0)
        self.assertEqual(status["inetractMode"], 0)
        self.assertIn(b"$130=297\r\n$131=210", peer.feed(b"$$\n"))
        self.assertIn(b"$130=275\r\n$131=200", Nova(module="red").feed(b"$$\n"))

    def test_interlocks_survive_reset(self):
        for scenario, key, value in (("cover", "coverPlateState", 1),
                                     ("lock", "inetractMode", 5),
                                     ("alarm", "alarm", "L2")):
            with self.subTest(scenario=scenario):
                peer = Nova(scenario)
                peer.feed(b"\x18~")
                self.assertEqual(payload(peer.feed(b"FF F2\n"), b"F2")[key], value)
                self.assertIn(b"Alarm", peer.feed(b"?"))
                self.assertEqual(peer.feed(b"G1 X3\nFF FC X1 Y2\n"), b"error:9\r\n" * 2)
                self.assertEqual(peer.position, [0, 0, 0])

    def test_split_at_every_byte(self):
        stream = (b"$I\n$$\r\n$G\n$#\n?FF FC X1 Y2\nFF S0 dGVzdA== 1.25 \n"
                  b"FF S1 AAAA\nFF S2 BBBB\nFF S3 G1 X2 Y3 F100 S0\nFF S9\n?")
        expected = Nova().feed(stream)
        self.assertIn(b"FF S9 200\r\n<Idle|MPos:2.000,3.000", expected)
        for i in range(len(stream) + 1):
            peer = Nova()
            self.assertEqual(peer.feed(stream[:i]) + peer.feed(stream[i:]), expected)

    def test_wrapped_transfer_and_hold(self):
        peer = Nova("wrapped-only")
        self.assertEqual(peer.feed(b"G1 X2\n"), b"error:20\r\n")
        self.assertEqual(peer.feed(b"FF S0 dGVzdA== 3.00\n"), b"FF ER 4\r\n")
        self.assertEqual(peer.feed(b"FF BD X0 Y1 X5 Y6\n"), b"FF BD 200\r\n")
        self.assertEqual(peer.feed(b"FF FC X2 Y2\n"), b"FF FC 200 3.00\r\n")
        lines = [b"FF S0 dGVzdA== 3.00", b"FF S1 AAAA", b"FF S2 BBBB",
                 b"FF S3 ; time 3.00", b"FF S3 G90", b"FF S3 G1 X2 Y3 S0"]
        self.assertEqual(peer.feed(b"\n".join(lines) + b"\n"), b"ok\r\n" * len(lines))
        self.assertEqual(peer.position, [0, 0, 0])
        self.assertIn(b"FF S4 200\r\n<Hold", peer.feed(b"!?"))
        self.assertEqual(peer.feed(b"FF S9\n"), b"error:9\r\n")
        self.assertEqual(peer.feed(b"~"), b"FF S5 200\r\n")
        self.assertEqual(peer.feed(b"FF S9\n"), b"FF S3 200\r\nok\r\nFF S9 200\r\n")
        self.assertEqual(peer.position, [2, 3, 0])

    def test_short_transfer_cancel_and_restart(self):
        peer = Nova()
        job = b"FF S2 GCode\nG1 X4 Y5 S0\n"
        self.assertIn(b"FF S6 200", peer.feed(job + b"G1 X9\x18"))
        self.assertNotIn(b"FF S9 200", peer.feed(b"FF S9\n"))
        self.assertEqual(peer.position, [0, 0, 0])
        self.assertIn(b"FF S9 200", peer.feed(job + b"FF S9\n"))
        self.assertEqual(peer.position, [4, 5, 0])

    def test_damaged_and_out_of_sequence(self):
        peer = Nova()
        self.assertEqual(peer.feed(b"FF S3 G1 X7\n"), b"FF ER 0\r\n")
        self.assertEqual(peer.feed(b"FF S2 GCode\nFF S9\n"), b"ok\r\nFF ER 4\r\n")
        self.assertEqual(peer.feed(b"G1 X7\xff\n"), b"error:11\r\n")
        self.assertEqual(peer.feed(b"G1 X7" + b" " * MAX_LINE + b"\n"), b"error:11\r\n")
        peer.feed(b"FF S2 GCode\n")
        for _ in range(MAX_JOB):
            peer.feed(b"G1 X1\n")
        self.assertEqual(peer.feed(b"G1 X2\n"), b"FF ER 4\r\n")
        self.assertFalse(peer.job)
        self.assertEqual(peer.position, [0, 0, 0])

    def test_grbl_position_and_limits(self):
        peer = Nova()
        self.assertIn(b"MPos:0.000", peer.feed(b"G1 X2?"))
        peer.feed(b" Y3\n$J=G91 X1 F100\n")
        self.assertIn(b"G90", peer.feed(b"$G\n"))
        self.assertEqual(peer.position, [3, 3, 0])
        self.assertEqual(peer.feed(b"G91 G0 Z2\nG0 X-1\n"), b"ok\r\n" * 2)
        self.assertEqual(peer.feed(b"G0 X300\n"), b"error:15\r\n")
        self.assertEqual(peer.feed(b"G2 X5\n"), b"error:20\r\n")
        self.assertEqual(peer.position, [2, 3, 2])
        self.assertEqual(peer.feed(b"$H\n"), b"ok\r\n")
        self.assertEqual(peer.position, [0, 0, 0])

    def test_flags_only_is_distinct_from_missing_opt(self):
        self.assertEqual(Nova("flags-only").feed(b"$I\n"),
                         b"[VER:1.3a.202506201830:]\r\n[OPT:PHBW]\r\nok\r\n")
        peer = Nova("masked-build")
        self.assertEqual(peer.feed(b"$I\n"),
                         b"[VER:1.3a.202506201830:]\r\n[OPT:PHBW]\r\n"
                         b"[MSG:**********************]\r\nok\r\n")
        self.assertEqual(Nova().feed(b"$I\n").count(b"[OPT:V,15,128]"), 1)

    def test_diagnostic_variants(self):
        self.assertEqual(Nova("silent-id").feed(b"$I\n"), b"")
        self.assertNotIn(b"[OPT:", Nova("missing-opt").feed(b"$I\n"))
        self.assertIn(b"FF F1 ", Nova("extended-id").feed(b"$I\n"))
        self.assertIn(b"FF F2 ", Nova("status").feed(b"$I\n"))
        peer = Nova("no-motion")
        self.assertIn(b"ok\r\n<Idle|MPos:0.000", peer.feed(b"G1 X3 Y4 S0\n?"))
        peer = Nova("mid-cover")
        self.assertEqual(peer.feed(b"G1 X2\nG1 X3\n"), b"FF LD 1\r\nok\r\nerror:9\r\n")
        self.assertEqual(peer.position, [0, 0, 0])


if __name__ == "__main__":
    unittest.main()
