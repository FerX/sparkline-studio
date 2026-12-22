#!/usr/bin/env python3
"""Synthetic NOVA USB peer for tests. Never opens an existing serial port.

Default: stdin to stdout. --pty: allocate a new Unix PTY, print its slave
path and exit on stdin activity. Timing, error injection and GRBL settings
are test assumptions. No physical effects, firmware or persisted settings.
"""
import argparse
import base64
import json
import math
import os
import re
import sys

CASES = ("direct", "wrapped-only", "cover", "lock", "alarm", "status",
         "mid-cover", "silent-id", "missing-opt", "flags-only", "masked-build", "extended-id", "no-motion")
MAX_LINE = 512
MAX_JOB = 4096
NUMBER = r"[+-]?(?:\d+(?:\.\d*)?|\.\d+)"
WORD = re.compile(r"([A-Z])(" + NUMBER + r")")
OK = ["ok"]
BAD = ["error:20"]


def packet(tag, obj):
    raw = json.dumps(obj, separators=(",", ":")).encode()
    return f"FF {tag} " + base64.b64encode(raw).decode()


class Nova:
    def __init__(self, scenario="direct", module="blue"):
        if scenario not in CASES or module not in ("blue", "red"):
            raise ValueError("invalid fixture")
        self.scenario = scenario
        self.area = (297, 210) if module == "blue" else (275, 200)
        self.cover = scenario == "cover"
        self.alarm = "L2" if scenario == "alarm" else "NONE"
        self.lock = scenario == "lock"
        self.position = [0., 0., 0.]
        self.line = bytearray()
        self.reset()

    def reset(self):
        self.line.clear()
        self.overflow = False
        self.relative = False
        self.hold = False
        self.focus = False
        self.phase = "idle"
        self.job = []

    @property
    def blocked(self):
        return self.cover or self.lock or self.alarm != "NONE"

    def identity(self):
        info = {"toocaaNova": {"SN": "SIM-ONLY", "version": "test.1"}}
        if self.scenario == "extended-id":
            info["laser"] = {"isOnline": True}
        return packet("F1", {"data": info})

    def status(self):
        busy = int(self.phase != "idle" or self.hold)
        return packet("F2", dict(alarm=self.alarm, inetractMode=5 if self.lock else 0,
                                 coverPlateState=int(self.cover), workState=busy,
                                 grblState=busy, usbConnectState=1))

    def observe(self, line):
        if line == "$I":
            if self.scenario == "silent-id":
                return []
            if self.scenario in ("flags-only", "masked-build"):
                result = ["[VER:1.3a.202506201830:]", "[OPT:PHBW]"]
                # Masking can change classification. Test it separately from OPT.
                if self.scenario == "masked-build":
                    result.append("[MSG:" + "*" * 22 + "]")
                return result + OK
            notices = {"cover": "FF LD 1", "lock": "FF ER 3", "alarm": "FF AL L2 1",
                       "status": self.status(), "extended-id": self.identity()}
            result = [notices.get(self.scenario, "FF LD 0"), "[VER:1.1h.20190825:]"]
            if self.scenario != "missing-opt":
                result.append("[OPT:V,15,128]")
            return result + OK
        if line == "$$":
            x, y = self.area
            return ["$13=0", "$22=0", "$30=1000", "$31=0", "$32=1",
                    "$100=80", "$101=80", f"$130={x}", f"$131={y}"] + OK
        if line == "$G":
            mode = "G91" if self.relative else "G90"
            return [f"[GC:G0 G54 G17 G21 {mode} G94 M5 M9 T0 F0 S0]"] + OK
        if line == "$#":
            return ["[G54:0,0,0]", "[G92:0,0,0]", "[TLO:0]"] + OK
        if line == "$N":
            return ["$N0=", "$N1="] + OK
        if line == "FF F1":
            return [self.identity()]
        if line == "FF F2":
            return [self.status()]
        if line == "FF R8":
            return ["FF ER 0"]  # no camera in this fixture
        return None

    def motion(self, line):
        # Only a small linear subset. Unsupported words never silently move.
        if line == "$H":
            self.position = [0., 0., 0.]
            return OK
        jog = line.startswith("$J=")
        text = (line[3:] if jog else line).split(";", 1)[0].strip()
        if not text or re.fullmatch(r"\([^()]*\)", text):
            return OK
        if WORD.sub("", text).strip():
            return BAD
        rel, axes, seen = self.relative, {}, set()
        for key, raw in WORD.findall(text):
            value = float(raw)
            if not math.isfinite(value):
                return BAD
            if key == "G" and value in (90, 91):
                rel = value == 91
            elif key in "XYZ":
                if key in seen:
                    return BAD
                seen.add(key)
                axes["XYZ".index(key)] = value
            elif not ((key == "G" and value in (0, 1, 17, 21, 40, 49, 54, 92.1, 94))
                      or (key == "M" and value in (2, 3, 4, 5, 7, 8, 9))
                      or (key in "FS" and value >= 0)):
                return BAD
        target = self.position.copy()
        for axis, value in axes.items():
            target[axis] = value + (target[axis] if rel else 0)
            if axis < 2 and not 0 <= target[axis] <= self.area[axis]:
                return ["error:15"]
        if not jog:
            self.relative = rel
        if axes and self.scenario == "mid-cover":
            self.cover = True
            return ["FF LD 1", "ok"]
        if self.scenario != "no-motion":
            self.position = target
        return OK

    def studio(self, line):
        if self.phase == "idle":
            if re.fullmatch(r"FF FC X" + NUMBER + r" Y" + NUMBER, line):
                self.focus = True
                return ["FF FC 200 3.00"]
            if re.fullmatch("FF BD" + "".join(" " + k + NUMBER for k in "XYXY"), line):
                return ["FF BD 200"]
            if line == "FF S2 GCode":
                self.phase = "raw"
                return OK
            if re.fullmatch(r"FF S0 [A-Za-z0-9+/]+=* \d+\.\d{2}( IsRotate)?", line):
                if not self.focus or line.endswith(" IsRotate"):
                    return ["FF ER 4"]
                self.phase = "preview"
                return OK
        if self.phase == "preview" and line.startswith(("FF S1 ", "FF S2 ")):
            if line.startswith("FF S2 "):
                self.phase = "wrapped"
            return OK
        if self.phase in ("wrapped", "raw"):
            if line == "FF S9":
                self.phase = "idle"
                job, self.job = self.job, []
                if not job:
                    return ["FF ER 4"]
                for block in job:
                    result = self.motion(block)
                    if result != OK:
                        return result if self.blocked else ["FF ER 4"]
                return ["FF S3 200", "ok", "FF S9 200"]
            if len(self.job) < MAX_JOB:
                if self.phase == "wrapped" and line.startswith("FF S3 "):
                    self.job.append(line[6:])
                    return OK
                if self.phase == "raw" and not line.startswith("FF "):
                    self.job.append(line)
                    return OK
        return ["FF ER 0" if self.phase == "idle" else "FF ER 4"]

    def command(self, line):
        answer = self.observe(line)
        if answer is not None:
            return answer
        if self.blocked or self.hold:
            return ["error:9"]
        if line.startswith("FF ") or self.phase != "idle":
            result = self.studio(line)
            if result[0].startswith("FF ER"):
                self.reset()
            return result
        if self.scenario == "wrapped-only":
            return BAD
        return self.motion(line)

    def realtime(self, byte):
        if byte == 24:
            active = self.phase != "idle" or self.hold
            self.reset()
            return (["FF S6 200"] if active else []) + ["Grbl 1.1h ['$' for help]"]
        if byte == ord("?"):
            state = ("Alarm" if self.blocked else "Hold:0" if self.hold else
                     "Run" if self.phase != "idle" else "Idle")
            pos = ",".join(f"{p:.3f}" for p in self.position)
            return [f"<{state}|MPos:{pos}|WCO:0,0,0|FS:0,0>"]
        if self.blocked:
            return []
        self.hold = byte == ord("!")
        return (["FF S4 200" if self.hold else "FF S5 200"]
                if self.phase != "idle" else [])

    def feed(self, data):
        out = bytearray()
        for byte in data:
            if byte in b"!?~\x18":
                records = self.realtime(byte)
            elif byte in (10, 13):
                if self.overflow:
                    self.reset()
                    records = ["error:11"]
                else:
                    line = self.line.decode("ascii").strip()
                    self.line.clear()
                    records = self.command(line) if line else []
            elif byte < 32 or byte > 126 or len(self.line) >= MAX_LINE:
                self.overflow = True
                continue
            else:
                self.line.append(byte)
                continue
            for record in records:
                out.extend((record + "\r\n").encode())
        return bytes(out)


def serve_pty(peer):
    import pty
    import select
    import time
    import tty

    master, slave = pty.openpty()
    try:
        tty.setraw(slave)
        os.set_blocking(master, False)
        print(os.ttyname(slave), flush=True)
        while True:
            ready, _, _ = select.select([master, sys.stdin], [], [])
            if sys.stdin in ready:
                return
            data = peer.feed(os.read(master, 512))
            while data:
                stop, writable, _ = select.select([sys.stdin], [master], [], 2)
                if stop or not writable:
                    return
                count = os.write(master, data[:7])
                data = data[count:]
                time.sleep(0.0005)
    finally:
        os.close(master)
        os.close(slave)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scenario", choices=CASES, default="direct")
    parser.add_argument("--module", choices=("blue", "red"), default="blue")
    parser.add_argument("--pty", action="store_true")
    args = parser.parse_args()
    controller = Nova(args.scenario, args.module)
    if args.pty:
        serve_pty(controller)
    else:
        while chunk := sys.stdin.buffer.read1(512):
            sys.stdout.buffer.write(controller.feed(chunk))
            sys.stdout.buffer.flush()
