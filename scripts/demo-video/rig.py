"""Films the running RadEAU desktop app with a real mouse pointer.

The app runs under Xvfb at twice its logical size (GDK_SCALE=2) and is started
through WebKitWebDriver, which is only asked where elements are; every move,
click, drag, scroll and key is a real X11 event sent with xdotool. ffmpeg
grabs the screen with the pointer. Marks (captions, clicks, zooms) go to a
JSON file that render.py turns into the finished video.
"""
import json
import math
import os
import pathlib
import socket
import subprocess
import time
import urllib.request

W, H = 2560, 1440
DISPLAY = ":77"
DRIVER = 4477


def rpc(method, params=None):
    with socket.create_connection(("127.0.0.1", 5555), timeout=30) as s:
        s.sendall((json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params or {}}) + "\n").encode())
        f = s.makefile("rb")
        while True:
            m = json.loads(f.readline())
            if m.get("id") == 1:
                if "error" in m:
                    raise RuntimeError(f"{method}: {m['error']}")
                return m["result"]


class Rig:
    def __init__(self, binary, home, out):
        self.out = pathlib.Path(out)
        self.out.mkdir(parents=True, exist_ok=True)
        self.env = dict(
            os.environ, DISPLAY=DISPLAY, GDK_SCALE="2", XCURSOR_SIZE="48", XCURSOR_THEME="Adwaita",
            XDG_CONFIG_HOME=f"{home}/config", XDG_DATA_HOME=f"{home}/data", XDG_CACHE_HOME=f"{home}/cache",
            TAURI_AUTOMATION="true", TAURI_WEBVIEW_AUTOMATION="true", GTK_THEME="Adwaita",
            # Software GL only: the shared-memory path paints this size at 56 fps, the DMABUF one at 9.
            WEBKIT_DISABLE_DMABUF_RENDERER="1",
        )
        self.procs = []
        self.marks = []
        self.t0 = None
        self.rec = None
        self.pos = (W // 2, H // 2)
        self._spawn(["Xvfb", DISPLAY, "-screen", "0", f"{W}x{H}x24", "-nocursor"][:-1], "xvfb")
        time.sleep(1)
        self._spawn(["openbox"], "openbox")
        self._spawn(["WebKitWebDriver", f"--port={DRIVER}"], "driver")
        time.sleep(1)
        r = self._wd("POST", "/session", {"capabilities": {"alwaysMatch": {"webkitgtk:browserOptions": {"binary": binary}}}})
        self.session = r["sessionId"]
        for _ in range(100):
            try:
                rpc("capture_status")
                break
            except OSError:
                time.sleep(0.2)
        while self.js("return !!document.getElementById('startup-overlay')"):
            time.sleep(0.2)
        wid = self._windows()
        self._x("windowmove", wid, 0, 0)
        self._x("windowsize", wid, W, H)
        self._x("mousemove", *self.pos)
        time.sleep(1.5)

    # ---- plumbing
    def _spawn(self, cmd, name):
        log = open(self.out / f"{name}.log", "w")
        p = subprocess.Popen(cmd, env=self.env, stdout=log, stderr=log, stdin=subprocess.PIPE)
        self.procs.append(p)
        return p

    def _x(self, *a):
        return subprocess.run(["xdotool", *map(str, a)], env=self.env, check=True, capture_output=True, text=True).stdout

    def _windows(self):
        best, area = None, 0
        for w in self._x("search", "--onlyvisible", "--name", "RadEAU").split():
            g = dict(l.split("=") for l in self._x("getwindowgeometry", "--shell", w).split())
            if int(g["WIDTH"]) * int(g["HEIGHT"]) > area:
                best, area = w, int(g["WIDTH"]) * int(g["HEIGHT"])
        return best

    def _wd(self, verb, path, body=None):
        req = urllib.request.Request(
            f"http://127.0.0.1:{DRIVER}{path}", method=verb,
            data=None if body is None else json.dumps(body).encode(), headers={"Content-Type": "application/json"})
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        with opener.open(req, timeout=60) as r:
            return json.load(r)["value"]

    def js(self, script, *args):
        return self._wd("POST", f"/session/{self.session}/execute/sync", {"script": script, "args": list(args)})

    # ---- where things are (screen pixels)
    def box(self, target, timeout=8.0):
        """target: a data-testid, a CSS selector starting with 'css:', or 'text:...'."""
        script = """
          const t = arguments[0];
          let els;
          if (t.startsWith('css:')) els = [...document.querySelectorAll(t.slice(4))];
          else if (t.startsWith('text:')) els = [...document.querySelectorAll('button,li,a,td,span,p,div,[role=tab],[role=option]')]
              .filter(e => e.textContent.trim() === t.slice(5));
          else els = [...document.querySelectorAll('[data-testid="' + t + '"]')];
          const v = els.map(e => e.getBoundingClientRect()).filter(r => r.width > 0 && r.height > 0);
          if (!v.length) return null;
          const r = v[v.length - 1];
          return [r.x, r.y, r.width, r.height];"""
        end = time.time() + timeout
        while True:
            r = self.js(script, target)
            if r:
                return [c * 2 for c in r]
            if time.time() > end:
                raise RuntimeError(f"not on screen: {target}")
            time.sleep(0.1)

    # ---- the hand
    def glide(self, x, y, speed=1.0):
        x0, y0 = self.pos
        d = math.hypot(x - x0, y - y0)
        if d < 2:
            return
        dur = min(1.15, 0.28 + d / 2600) / speed
        start = time.time()
        bow = min(60, d * 0.06)
        nx, ny = -(y - y0) / d, (x - x0) / d
        x11 = self._mover()
        while True:
            u = min(1.0, (time.time() - start) / dur)
            e = u * u * u * (u * (6 * u - 15) + 10)
            b = math.sin(math.pi * e) * bow
            x11.stdin.write(f"mousemove {x0 + (x - x0) * e + nx * b:.0f} {y0 + (y - y0) * e + ny * b:.0f}\n".encode())
            x11.stdin.flush()
            if u >= 1:
                break
            time.sleep(1 / 60)
        self.pos = (x, y)

    def _mover(self):
        if not getattr(self, "_mv", None) or self._mv.poll() is not None:
            self._mv = subprocess.Popen(["xdotool", "-"], env=self.env, stdin=subprocess.PIPE, stderr=subprocess.DEVNULL)
        return self._mv

    def to(self, target, dx=0.5, dy=0.5, speed=1.0):
        x, y, w, h = self.box(target)
        self.glide(x + w * dx, y + h * dy, speed)

    def click(self, target=None, dx=0.5, dy=0.5, after=0.5, speed=1.0):
        if target:
            self.to(target, dx, dy, speed)
            time.sleep(0.18)
        self.mark("click", x=self.pos[0], y=self.pos[1])
        self._x("mousedown", 1)
        time.sleep(0.07)
        self._x("mouseup", 1)
        time.sleep(after)

    def drag(self, src, dst, sdx=0.5, sdy=0.5, ddx=0.5, ddy=0.5, after=0.6):
        self.to(src, sdx, sdy)
        time.sleep(0.25)
        self.mark("click", x=self.pos[0], y=self.pos[1])
        self._x("mousedown", 1)
        time.sleep(0.15)
        self.glide(self.pos[0] + 14, self.pos[1] + 6)
        self.to(dst, ddx, ddy, speed=0.8)
        time.sleep(0.3)
        self._x("mouseup", 1)
        self.mark("click", x=self.pos[0], y=self.pos[1])
        time.sleep(after)

    def scroll(self, notches, gap=0.09):
        for _ in range(abs(notches)):
            self._x("click", 5 if notches > 0 else 4)
            time.sleep(gap)

    def scroll_to(self, target, lo=0.2, hi=0.85):
        """Turns the wheel until the middle of `target` is on the screen's lo..hi band."""
        for _ in range(60):
            _, y, _, h = self.box(target)
            mid = (y + min(h, 400) / 2) / H
            if lo <= mid <= hi:
                return
            self.scroll(1 if mid > hi else -1, gap=0.07)

    def type(self, text, clear=False, delay=75, after=0.4):
        if clear:
            self.key("ctrl+a")
            time.sleep(0.1)
        self._x("type", "--delay", delay, text)
        time.sleep(after)

    def key(self, k, after=0.2):
        self._x("key", k)
        time.sleep(after)

    # ---- the film
    def start(self, name):
        self.name = name
        self.marks = []
        path = self.out / f"{name}.mkv"
        self.rec = self._spawn(
            ["ffmpeg", "-y", "-loglevel", "warning", "-analyzeduration", "0", "-probesize", "32", "-f", "x11grab", "-draw_mouse", "1", "-framerate", "30",
             "-video_size", f"{W}x{H}", "-i", DISPLAY, "-c:v", "libx264", "-preset", "ultrafast", "-crf", "14",
             "-threads", "2", str(path)], f"ffmpeg-{name}")
        while not path.exists() or path.stat().st_size == 0:
            time.sleep(0.02)
        self.t0 = time.time()

    def mark(self, kind, **kw):
        if self.t0:
            self.marks.append({"t": round(time.time() - self.t0, 3), "kind": kind, **kw})

    def say(self, text):
        self.mark("say", text=text)

    def zoom(self, target=None, pad=0.0):
        """Zoom on an element, or back to the whole window."""
        self.mark("zoom", box=self.box(target) if isinstance(target, str) else target)

    def hold(self, s):
        time.sleep(s)

    def stop(self):
        end = time.time() - self.t0
        self.rec.stdin.write(b"q")
        self.rec.stdin.flush()
        self.rec.wait(60)
        (self.out / f"{self.name}.json").write_text(json.dumps({"end": end, "marks": self.marks}, indent=1))
        self.t0 = None

    def shot(self, path):
        subprocess.run(["import", "-window", "root", str(path)], env=self.env, check=True)

    def close(self):
        try:
            self._wd("DELETE", f"/session/{self.session}")
        except Exception:
            pass
        for p in reversed(self.procs):
            p.terminate()
