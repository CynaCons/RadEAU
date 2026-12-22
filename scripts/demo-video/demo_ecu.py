"""The simulated vehicle of the demo videos, on a real network interface.

Runs in its own network namespace (setup.sh) and puts the frames of
ecu-netsim's monitor link on the interface as they arrive. The dynamics ECU
(service 0x1104) is this script's: it listens for the HMI's DriverRequest
(service 0x1301) on the wire and answers with its behaviour. No request for
500 ms means Comfort at full torque.

  python3 demo_ecu.py IFACE MONITOR_HOST:PORT [--no-doip]

--no-doip leaves out the simulator's own DoIP traffic, for the video in which
doip-ecu-sim is the diagnostic entity.
"""
import math
import socket
import struct
import sys
import threading
import time

ETH_P_ALL = 0x0003
PACKET_OUTGOING = 4
# mode -> (cruise speed m/s, acceleration limit m/s^2)
MODES = {0: (15.0, 1.2), 1: (22.0, 2.0), 2: (36.0, 5.0)}

request = {"mode": 1, "torque": 100, "at": 0.0}


def checksum(data):
    if len(data) % 2:
        data += b"\0"
    s = sum(struct.unpack(f"!{len(data) // 2}H", data))
    while s >> 16:
        s = (s & 0xFFFF) + (s >> 16)
    return ~s & 0xFFFF


def listen(sock):
    while True:
        frame, addr = sock.recvfrom(2048)
        if addr[2] == PACKET_OUTGOING or len(frame) < 60 - 2 or frame[12:14] != b"\x08\x00" or frame[23] != 17:
            continue
        udp = 14 + (frame[14] & 15) * 4
        if frame[udp + 8 : udp + 12] == b"\x13\x01\x80\x01":
            mode, torque = frame[udp + 24], frame[udp + 25]
            if mode in MODES:
                if mode != request["mode"]:
                    print(f"{time.time():.3f} DriverRequest mode {request['mode']} -> {mode}", flush=True)
                request.update(mode=mode, torque=min(torque, 100), at=time.monotonic())


class Dynamics:
    def __init__(self):
        self.speed, self.accel, self.last = 22.0, 0.0, time.monotonic()

    def payload(self):
        now = time.monotonic()
        dt, self.last = min(now - self.last, 0.1), now
        fresh = now - request["at"] < 0.5
        mode, torque = (request["mode"], request["torque"]) if fresh else (1, 100)
        cruise, limit = MODES[mode]
        target = cruise + 1.2 * math.sin(now * 0.7) + 0.4 * math.sin(now * 2.3)
        want = max(-4.0, min(limit * torque / 100, (target - self.speed) * 1.5))
        self.accel += (want - self.accel) * min(1.0, dt * 6)
        self.speed = max(0.0, self.speed + self.accel * dt)
        yaw = 0.05 * math.sin(now * 0.4)
        return struct.pack("!HhhB", round(self.speed * 100), round(yaw * 1000), round(self.accel * 1000), mode)


def patch(frame, payload):
    """The simulator's DynamicsState frame with this ECU's payload."""
    ihl = (frame[14] & 15) * 4
    udp = 14 + ihl
    someip = bytearray(frame[udp + 8 : udp + 24])
    someip[4:8] = struct.pack("!I", 8 + len(payload))
    body = bytes(someip) + payload
    ip = bytearray(frame[14:udp])
    ip[2:4] = struct.pack("!H", ihl + 8 + len(body))
    ip[10:12] = b"\0\0"
    ip[10:12] = struct.pack("!H", checksum(bytes(ip)))
    ports = frame[udp : udp + 4]
    length = struct.pack("!H", 8 + len(body))
    pseudo = bytes(ip[12:20]) + b"\0\x11" + length
    csum = checksum(pseudo + ports + length + b"\0\0" + body) or 0xFFFF
    return frame[:14] + bytes(ip) + ports + length + struct.pack("!H", csum) + body


def main():
    iface, monitor = sys.argv[1], sys.argv[2]
    no_doip = "--no-doip" in sys.argv
    host, port = monitor.rsplit(":", 1)
    wire = socket.socket(socket.AF_PACKET, socket.SOCK_RAW, socket.htons(ETH_P_ALL))
    wire.bind((iface, 0))
    threading.Thread(target=listen, args=(wire,), daemon=True).start()
    link = socket.create_connection((host, int(port))).makefile("rb")
    print(link.readline().decode().strip()[:80], flush=True)
    dynamics = Dynamics()
    while True:
        size = struct.unpack("!I", link.read(4))[0]
        record = link.read(size)
        if struct.unpack("!H", record[8:10])[0] >= 0xFFFE:
            continue
        frame = record[11:]
        if len(frame) < 14:
            continue
        if frame[12:14] == b"\x08\x00" and frame[23] in (6, 17):
            udp = 14 + (frame[14] & 15) * 4
            if no_doip and 13400 in struct.unpack("!HH", frame[udp : udp + 4]):
                continue
            if frame[23] == 17 and frame[udp + 8 : udp + 12] == b"\x11\x04\x80\x01":
                frame = patch(frame, dynamics.payload())
        try:
            wire.send(frame)
        except OSError:
            pass  # e.g. the runt frame, or a frame over the MTU


main()
