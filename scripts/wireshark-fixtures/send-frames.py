# Sends every frame of a pcap onto an interface (AF_PACKET), optionally
# inserting an 802.1Q tag, keeping the inter-frame gaps (scaled).
import socket, struct, sys, time
path, iface = sys.argv[1], sys.argv[2]
vlan = int(sys.argv[3]) if len(sys.argv) > 3 and sys.argv[3] != '-' else None
limit_s = float(sys.argv[4]) if len(sys.argv) > 4 else 1e9
data = open(path, 'rb').read()
magic = data[:4]
assert magic == bytes.fromhex('4d3cb2a1'), magic
off = 24
recs = []
while off + 16 <= len(data):
    sec, frac, cap, orig = struct.unpack('<IIII', data[off:off+16])
    recs.append((sec + frac / 1e9, data[off+16:off+16+cap]))
    off += 16 + cap
s = socket.socket(socket.AF_PACKET, socket.SOCK_RAW)
s.bind((iface, 0))
t0 = recs[0][0]; w0 = time.time(); n = 0
for t, frame in recs:
    if t - t0 > limit_s: break
    due = w0 + (t - t0)
    d = due - time.time()
    if d > 0: time.sleep(d)
    if vlan is not None:
        frame = frame[:12] + struct.pack('>HH', 0x8100, vlan) + frame[12:]
    s.send(frame); n += 1
print('sent', n)
