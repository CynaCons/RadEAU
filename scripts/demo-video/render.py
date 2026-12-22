"""Turns a take of film.py into the finished video.

  python3 render.py NAME OUT_DIR [--at SECONDS ...]

Reads /tmp/film/NAME.mkv and NAME.json; writes NAME.mp4 (H.264). --at writes stills instead. The app picture is never
altered: it is scaled, zoomed (crop) and gets a ring where the mouse was
pressed; captions sit under it. No cuts, no speed changes.
"""
import json
import pathlib
import subprocess
import sys

import cv2
import numpy as np
from PIL import Image, ImageDraw, ImageFont

SRC = pathlib.Path("/tmp/film")
W, H = 2560, 1440
OW, OH = 1920, 1080
AW, AH = 1728, 972  # the app window in the picture
AX, AY = (OW - AW) // 2, 14
BG = (30, 23, 19)  # BGR
FPS = 30
END = 3.0
FONT = "/usr/share/fonts/opentype/inter/Inter-{}.otf"


def font(weight, size):
    return ImageFont.truetype(FONT.format(weight), size)


def strip(text):
    im = Image.new("RGB", (OW, OH - AY - AH), BG[::-1])
    if text:
        d = ImageDraw.Draw(im)
        d.text((OW // 2, im.height // 2), text, font=font("Medium", 42), fill=(236, 240, 246), anchor="mm")
    return np.asarray(im)[:, :, ::-1]


def end_card():
    im = Image.new("RGB", (OW, OH), BG[::-1])
    d = ImageDraw.Draw(im)
    d.text((OW // 2, 440), "RadEAU", font=font("Bold", 130), fill=(236, 240, 246), anchor="mm")
    d.text((OW // 2, 570), "Measure, simulate and diagnose Automotive Ethernet", font=font("Regular", 48), fill=(190, 200, 212), anchor="mm")
    d.text((OW // 2, 660), "Free and open source  ·  github.com/CynaCons/RadEAU", font=font("Regular", 40), fill=(88, 150, 240), anchor="mm")
    d.text((OW // 2, 1000), "Filmed on a simulated vehicle network", font=font("Regular", 28), fill=(130, 140, 152), anchor="mm")
    return np.asarray(im)[:, :, ::-1]


def ease(u):
    u = min(1.0, max(0.0, u))
    return u * u * (3 - 2 * u)


def view_of(box):
    """The crop (x, y, w) that shows `box` with some air, at 16:9."""
    if box is None:
        return (0.0, 0.0, float(W))
    x, y, w, h = box
    vw = min(W, max(w * 1.12, h * 1.2 * W / H, W * 0.5))
    vh = vw * H / W
    return (min(max(x + w / 2 - vw / 2, 0), W - vw), min(max(y + h / 2 - vh / 2, 0), H - vh), vw)


def main():
    name, out = sys.argv[1], pathlib.Path(sys.argv[2])
    out.mkdir(parents=True, exist_ok=True)
    stills = [float(a) for a in sys.argv[sys.argv.index("--at") + 1:]] if "--at" in sys.argv else None
    take = json.loads((SRC / f"{name}.json").read_text())
    dur = float(subprocess.check_output(["ffprobe", "-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0", str(SRC / f"{name}.mkv")]))
    lead = max(0.0, dur - take["end"])  # what the grabber filmed before the clock started
    marks = take["marks"]
    says = [(m["t"], strip(m["text"])) for m in marks if m["kind"] == "say"]
    clicks = [m for m in marks if m["kind"] == "click"]
    zooms = [(m["t"], view_of(m["box"])) for m in marks if m["kind"] == "zoom"]
    blank = strip(None)
    canvas = np.empty((OH, OW, 3), np.uint8)
    canvas[:] = BG

    def compose(frame, t):
        a = b = (0.0, 0.0, float(W))
        at = -9.0
        for zt, v in zooms:
            if zt <= t:
                a, b, at = b, v, zt
        k = ease((t - at) / 0.7)
        x, y, vw = (a[i] + (b[i] - a[i]) * k for i in range(3))
        s = AW / vw
        m = np.float32([[s, 0, -x * s], [0, s, -y * s]])
        app = cv2.resize(frame, (AW, AH), interpolation=cv2.INTER_AREA) if vw >= W - 1 else cv2.warpAffine(frame, m, (AW, AH), flags=cv2.INTER_LINEAR)
        for c in clicks:
            age = t - c["t"]
            if 0 <= age < 0.5:
                p = (int((c["x"] - x) * s), int((c["y"] - y) * s))
                over = app.copy()
                cv2.circle(over, p, int(14 + 46 * ease(age / 0.5)), (80, 190, 255), 5, cv2.LINE_AA)
                app = cv2.addWeighted(over, 1 - age / 0.5, app, age / 0.5, 0)
        canvas[AY:AY + AH, AX:AX + AW] = app
        cap, st = blank, -9.0
        for n, (ct, img) in enumerate(says):
            if ct <= t:
                cap, st, prev = img, ct, says[n - 1][1] if n else blank
        if t - st < 0.25:
            cap = cv2.addWeighted(cap, (t - st) / 0.25, prev, 1 - (t - st) / 0.25, 0)
        canvas[AY + AH:] = cap
        return canvas

    if stills is not None:
        for t in stills:
            raw = subprocess.check_output(["ffmpeg", "-loglevel", "error", "-ss", str(t + lead), "-i", str(SRC / f"{name}.mkv"), "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "bgr24", "-"])
            cv2.imwrite(str(out / f"{name}-{t:05.1f}.png"), compose(np.frombuffer(raw, np.uint8).reshape(H, W, 3), t))
        return
    dec = subprocess.Popen(["ffmpeg", "-loglevel", "error", "-ss", str(lead), "-i", str(SRC / f"{name}.mkv"), "-r", str(FPS), "-f", "rawvideo", "-pix_fmt", "bgr24", "-"], stdout=subprocess.PIPE, bufsize=W * H * 3)
    enc = subprocess.Popen(["ffmpeg", "-y", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", "bgr24", "-s", f"{OW}x{OH}", "-r", str(FPS), "-i", "-", "-c:v", "libx264", "-preset", "medium", "-crf", "20", "-pix_fmt", "yuv420p", "-movflags", "+faststart", str(out / f"{name}.mp4")], stdin=subprocess.PIPE)
    n = 0
    last = canvas
    while True:
        raw = dec.stdout.read(W * H * 3)
        if len(raw) < W * H * 3:
            break
        last = compose(np.frombuffer(raw, np.uint8).reshape(H, W, 3), n / FPS)
        enc.stdin.write(last.tobytes())
        n += 1
    card, last = end_card(), last.copy()
    for i in range(int(END * FPS)):
        k = ease(i / 12)
        enc.stdin.write(cv2.addWeighted(card, k, last, 1 - k, 0).tobytes())
    enc.stdin.close()
    enc.wait()
    print(f"{name}.mp4: {n / FPS + END:.1f} s")


main()
