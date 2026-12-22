#!/usr/bin/env python3
"""Independent minimal GRBL query/stream fixture on a newly allocated Unix PTY.

Not a firmware/planner simulator. Never enumerates or opens an existing device.
The parent receives only the newly created slave path, then controls lifetime via
stdin. Ordinary accepted job bytes are recorded to the supplied temporary file.
"""
import os
import pathlib
import pty
import select
import sys
import tty
import time

master, slave = pty.openpty()
tty.setraw(slave)
print(os.ttyname(slave), flush=True)
line = bytearray()
position = 0.0
capture = pathlib.Path(sys.argv[1])
fault = sys.argv[2] if len(sys.argv) > 2 else 'healthy'
job_lines = 0

def reply(data):
    # Separate process, deliberately fragmented writes: the host cannot rely on
    # read boundaries coinciding with GRBL records.
    for offset in range(0, len(data), 3):
        os.write(master, data[offset:offset+3])
        time.sleep(0.0005)

with capture.open('wb') as stream:
    while True:
        readable, _, _ = select.select([master, sys.stdin], [], [], 0.1)
        if sys.stdin in readable:
            break
        if master not in readable:
            continue
        data = os.read(master, 512)
        for byte in data:
            if byte == ord('?'):
                reply(f'<Idle|WPos:{position:.3f},0,0|WCO:0,0,0|FS:0,0>\r\n'.encode())
            elif byte == 0x18:
                reply(b"Grbl 1.1h ['$' for help]\r\n")
                line.clear()
            elif byte == 10:
                command = line.decode('ascii')
                line.clear()
                replies = {
                    '$I': '[VER:1.1h.20190825:]\r\n[OPT:V,15,128]\r\n',
                    '$$': '$13=0\r\n$22=0\r\n$30=1000\r\n$31=0\r\n$32=1\r\n$100=80\r\n$101=80\r\n',
                    '$G': '[GC:G0 G54 G17 G21 G90 G94 M5 M9 T0 F0 S0]\r\n',
                    '$#': '[G54:0,0,0]\r\n[G92:0,0,0]\r\n[TLO:0]\r\n',
                    '$N': '$N0=\r\n$N1=\r\n',
                }
                if command == '$I' and fault == 'board':
                    # Split after a 24-byte board notice and six bytes of VER.
                    first = b'[V4.00(8M.H35.20230512)]\r\n[VER:1'
                    assert len(first) == 32
                    reply(first)
                    time.sleep(0.045)
                    reply(b'.1h.2023051201:]\r\n[OPT:VMPH,63,256]\r\n'
                          b'[MSG:Using machine:TTS-20 PRO_20230512]\r\n'
                          b'[MSG:Mode=AP:SSDI=test:IP=1.2.3.4:MAC=12-34-56-78-90-AB]\r\n')
                elif command in replies:
                    reply(replies[command].encode())
                elif command.startswith('G1 '):
                    for word in command.split():
                        if word.startswith('X'):
                            position = float(word[1:])
                    stream.write(command.encode() + b'\n')
                    stream.flush()
                    job_lines += 1
                    if fault == 'disconnect' and job_lines == 1:
                        sys.exit(0)
                    if fault == 'lost-ack' and job_lines == 1:
                        continue
                else:
                    reply(b'error:20\r\n')
                    continue
                reply(b'ok\r\n')
            elif byte != 13:
                line.append(byte)
os.close(master)
os.close(slave)
