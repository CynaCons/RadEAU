# Writes the IPv4 packets of a pcap's frames into a tun device, so a capture
# on it records them as raw IP (the kernel side of a VPN adapter).
import fcntl, os, struct, sys, time
path, name, limit_s = sys.argv[1], sys.argv[2], float(sys.argv[3])
TUNSETIFF, IFF_TUN, IFF_NO_PI = 0x400454ca, 0x0001, 0x1000
fd = os.open('/dev/net/tun', os.O_RDWR)
fcntl.ioctl(fd, TUNSETIFF, struct.pack('16sH', name.encode(), IFF_TUN | IFF_NO_PI))
os.system(f'ip addr add 10.99.0.1/24 dev {name}; ip link set {name} up')
time.sleep(float(sys.argv[4]) if len(sys.argv) > 4 else 2.5)
data = open(path, 'rb').read(); off = 24; recs = []
while off + 16 <= len(data):
    sec, frac, cap, orig = struct.unpack('<IIII', data[off:off+16])
    recs.append((sec + frac / 1e9, data[off+16:off+16+cap])); off += 16 + cap
t0 = recs[0][0]; w0 = time.time(); n = 0
for t, frame in recs:
    if t - t0 > limit_s: break
    l2 = 14
    et = frame[12:14]
    if et == b'\x81\x00': et = frame[16:18]; l2 = 18
    if et != b'\x08\x00': continue
    d = w0 + (t - t0) - time.time()
    if d > 0: time.sleep(d)
    os.write(fd, frame[l2:]); n += 1
print('wrote', n)
time.sleep(1)
