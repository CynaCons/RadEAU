"""Films the demo videos: python3 film.py main|doip|tour [--dry]

--dry plays the scene without recording and drops a screenshot per beat.
Run setup.sh first (doip needs its "doip" mode).
"""
import json
import pathlib
import shutil
import socket
import struct
import subprocess
import sys
import time

from rig import H, W, Rig, rpc

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[1]
OUT = pathlib.Path("/tmp/film")
HOME = pathlib.Path("/tmp/demo-home")
# Narrow columns, so that the cycle time (delta per key) is on screen at 1280.
COLUMNS = dict(time=84, dir=58, source=88, protocol=86, svcmethod=138, name=222, type=92, session=68, length=66,
               payload=60, dglobal=70, dkey=84)


def settings(view, ui=None):
    shutil.rmtree(HOME, ignore_errors=True)
    cfg = HOME / "config/com.cynacons.radeau"
    cfg.mkdir(parents=True)
    (cfg / "settings.json").write_text(json.dumps({
        "autosave": True,
        "recording": {"dir": "/tmp/demo/recordings"},
        "capture": {"liveInterfaceId": "eth1", "sourceKind": "live"},
        "ui": {"app.view": view, "trace.columnWidths": COLUMNS, "simulation.railExpanded": False,
               "signals.plotOptions": {"windowS": 15}, "signals.renderer": "canvas",
               "protocols.railExpanded": False, "protocols.page": "doip", "protocols.autoRefresh": True,
               "doip.connectForm": {"testerAddress": "0x0E80", "targetName": "BCM", "targetAddress": "0x1A01"}, **(ui or {})},
    }))


class Beats:
    def __init__(self, rig, dry):
        self.r, self.dry, self.n = rig, dry, 0

    def __call__(self, text=None, hold=0.0):
        if self.dry:
            self.n += 1
            self.r.shot(OUT / f"dry-{self.n:02d}.png")
        if text is not None:
            self.r.say(text)
        time.sleep(hold)


def idle(rig):
    if rpc("capture_status").get("running"):
        rpc("capture_stop")
        time.sleep(0.5)
        rpc("trace_clear")
    rig.glide(W * 0.55, H * 0.6)
    time.sleep(1)


def expand_row(r, name):
    """The expand arrow of the trace row that shows `name`."""
    return r.js(
        """const tr = [...document.querySelectorAll('[data-testid=trace-table] tr')].find(t => t.textContent.includes(arguments[0]));
        return tr && tr.querySelector('[data-testid^=trace-expand-btn]').dataset.testid;""", name)


def main(r, beat):
    """Trace, one signal, its graph, a request from the rest-bus, the graph again."""
    rpc("catalog_import", {"path": "/tmp/demo.arxml"})
    pathlib.Path("/tmp/demo").mkdir(exist_ok=True)
    shutil.copy(HERE / "restbus-hmi.json", "/tmp/demo/hmi.json")
    rpc("restbus_load", {"path": "/tmp/demo/hmi.json"})
    idle(r)
    if not beat.dry:
        r.start("main")
    time.sleep(0.6)
    beat("Start capturing on the vehicle network", 0.8)
    r.click("appbar-run-btn", after=1.2)
    beat("Every protocol in one trace: SOME/IP, SD, PTP, DoIP, AVTP…")
    r.to("trace-col-header-protocol", dy=2.2)
    r.glide(r.pos[0], H * 0.93, speed=0.35)
    r.hold(0.5)
    beat("Δ per key is the cycle time of each message")
    r.to("trace-col-header-dkey", dy=1.8)
    r.zoom([W * 0.5, 90, W * 0.5, H * 0.5])
    r.glide(r.pos[0], 580, speed=0.45)
    r.hold(2.2)
    r.zoom()
    beat("Open a frame: Ethernet, IPv4, UDP, SOME/IP, signals")
    r.click(expand_row(r, "DynamicsState"), after=1.0)
    idx = r.js("return document.querySelector('[data-testid^=trace-decoded-]:not([data-testid*=row]):not([data-testid*=scaled])').dataset.testid.split('-').pop()")
    for layer in range(4):
        r.to(f"trace-detail-layer-toggle-{layer}", dx=0.05, speed=1.6)
        r.hold(0.12)
    r.click("trace-detail-layer-toggle-3", dx=0.05, after=1.3)
    beat()
    r.click("trace-detail-layer-toggle-3", dx=0.05, after=0.5)
    beat("The signals are decoded with your ARXML. Let's follow VehicleSpeed")
    r.zoom("css:[data-testid^=trace-detail-payload], [data-testid=trace-decoded-%s]" % idx)
    r.to("trace-decoded-row-0", dx=0.08)
    r.hold(0.4)
    r.to("trace-decoded-scaled-0", dx=0.8, speed=0.7)
    r.hold(2.0)
    r.zoom()
    r.click("css:[data-testid^=trace-expand-btn][aria-expanded=true]", after=0.4)

    beat("In the Signals view, find it and drag it into the graph")
    r.click("nav-signals", after=0.7)
    r.click("signals-split-toggle", after=0.4)
    r.click("signals-search-input", dx=0.4, after=0.3)
    r.type("speed", after=0.7)
    r.drag("signals-explorer-signal-1104-8001--vehicle-speed", "signals-time-pane-1", sdx=0.35, after=0.8)
    beat("Add the drive mode the ECU reports")
    r.click("signals-search-input", dx=0.4, after=0.2)
    r.type("drivemode", clear=True, after=0.7)
    r.drag("signals-explorer-signal-1104-8001--drive-mode", "signals-time-pane-2", sdx=0.35, after=0.6)
    r.click("signals-explorer-collapse-btn", after=0.5)
    beat("Live: the car cruises in Comfort mode")
    r.to("signals-time-pane-1", dx=0.62, dy=0.45)
    r.hold(3.0)
    beat()

    beat("Now play a missing ECU: the driver's HMI")
    r.click("nav-simulation", after=0.9)
    r.click("restbus-target", after=0.8)
    beat()
    r.click("text:eth1", after=0.7)
    beat("Send on the same network, live")
    r.click("restbus-start", after=1.4)
    beat("Change the cycle time while it runs: 100 ms to 20 ms")
    r.zoom([330, 560, 1500, 700])
    r.click("restbus-row-DriverRequest-cycle", dy=0.35, after=0.3)
    r.key("ctrl+a")
    r.type("20", delay=160, after=0.3)
    r.key("Return", after=1.4)
    r.click("restbus-row-DriverRequest-expand", after=0.9)
    beat("Pick the value to send from a drop-down: request Sport")
    r.click("restbus-signal-DriverRequest-RequestedMode-table", after=1.2)
    beat()
    r.click("css:[role=option]:nth-of-type(3)", after=0.9)
    r.zoom()
    beat("Back to the graph: the ECU switches to Sport and accelerates")
    r.click("nav-signals", after=0.4)
    r.to("signals-time-pane-2", dx=0.7, dy=0.5)
    r.hold(2.4)
    beat()
    beat("Measure it: two cursors, exact samples")
    r.click("plotter-pause-btn", after=0.5)
    x, y, w, h = r.box("signals-time-pane-1")
    r.glide(x + w * 0.5, y + h * 0.7)
    r.mark("click", x=r.pos[0], y=r.pos[1])
    r._x("mousedown", 1)
    r.glide(x + w * 0.93, y + h * 0.55, speed=0.5)
    r._x("mouseup", 1)
    r.hold(2.5)
    beat()
    beat("And our request is in the trace, sent every 20 ms")
    r.click("nav-trace", after=0.8)
    row = r.js("""const e = [...document.querySelectorAll('[data-testid=trace-table] tr')].find(t => t.textContent.includes('DriverRequest'));
      const b = e.getBoundingClientRect(); return [b.y * 2, b.height * 2];""")
    r.glide(500, row[0] + row[1] / 2)
    r.hold(0.4)
    r.zoom([W * 0.5, row[0] - 400, W * 0.5, H * 0.5])
    r.glide(W * 0.955, row[0] + row[1] * 0.75, speed=0.6)
    beat()
    r.hold(2.8)
    r.zoom()
    r.hold(1.0)


def doip(r, beat):
    """The vehicle announces itself, connect, three requests, back to the trace."""
    rpc("catalog_import", {"path": "/tmp/demo.arxml"})
    pathlib.Path("/tmp/demo").mkdir(exist_ok=True)
    shutil.copy(ROOT / "fixtures/odx/synthetic-bcm.pdx", "/tmp/demo/bcm.pdx")
    rpc("diag_db_import", {"path": "/tmp/demo/bcm.pdx"})
    idle(r)
    rpc("capture_start", {"source": {"kind": "live", "interfaceId": "eth1"}})
    time.sleep(2)
    if not beat.dry:
        r.start("doip")
    time.sleep(0.6)
    beat("Live trace, filtered to DoIP. The vehicle is still off", 0.2)
    r.click("trace-filter-expr-input", dx=0.3, after=0.3)
    r.scroll(-6, gap=0.05)
    r.type("proto == doip", after=0.4)
    r.key("Return", after=1.0)
    r.glide(W * 0.5, H * 0.55)
    beat("Power on: the vehicle announces itself")
    r._spawn([str(HERE / "power_on.sh"), str(ROOT / "target/debug")], "power")
    r.hold(2.0)
    r.click("css:[data-testid^=trace-expand-btn]", after=0.8)
    n = r.js("return document.querySelectorAll('[data-testid^=trace-detail-layer-toggle-]').length")
    r.click(f"trace-detail-layer-toggle-{n - 1}", dx=0.05, after=0.6)
    beat("Its VIN, logical address, EID and GID")
    r.zoom([W * 0.08, 380, W * 0.6, 760])
    r.glide(W * 0.3, H * 0.62, speed=0.6)
    r.hold(2.6)
    r.zoom()
    r.click("css:[data-testid^=trace-expand-btn]", after=0.4)

    beat("Open the DoIP tester and connect")
    r.click("nav-protocols", after=0.9)
    r.click("doip-field-entity", after=0.2)
    r.type("10.42.0.1", after=0.3)
    r.click("doip-connect-btn", after=1.6)
    r.to("doip-state-name")
    beat("Routing activated. Ask for the VIN: 22 F1 90")
    r.hold(1.2)
    r.click("doip-request-input", after=0.2)
    r.type("22 F1 90", delay=110, after=0.4)
    r.click("doip-send-btn", after=0.8)
    r.click("css:[data-testid^=doip-history-row-]", dx=0.3, after=0.5)
    beat("The answer, with every message and its wire time")
    r.scroll_to("css:[data-testid^=doip-history-detail]", 0.3, 0.6)
    r.hold(2.4)
    r.click("css:[data-testid^=doip-history-row-]", dx=0.3, after=0.3)
    beat("Read the fault memory: 19 02 FF")
    r.click("doip-request-input", after=0.2)
    r.type("19 02 FF", clear=True, delay=110, after=0.4)
    r.click("doip-send-btn", after=1.6)
    beat("A slow self test: the ECU answers 'response pending' first")
    r.click("doip-request-input", after=0.2)
    r.type("31 03 02 01", clear=True, delay=110, after=0.4)
    r.click("doip-send-btn", after=0.6)
    r.hold(2.6)
    beat()
    beat("The console decodes every exchange, with the wire times")
    r.scroll_to("doip-trace-table", 0.2, 0.6)
    r.hold(1.0)
    r.click("css:[data-testid^=doip-trace-row-]", dx=0.3, after=1.2)
    beat()
    r.hold(2.5)
    beat("And in the trace, frame by frame")
    r.click("nav-trace", after=0.6)
    r.glide(W * 0.3, H * 0.7)  # clear of the rail's tooltips
    r.click("trace-display-settings-btn", after=0.6)
    r.click("trace-mode-sequential", after=0.5)
    r.key("Escape", after=0.8)
    beat()
    r.glide(W * 0.45, H * 0.6, speed=0.5)
    r.hold(2.5)


def tour(r, beat):
    """The other views, a few seconds each, on the built-in simulator."""
    rpc("catalog_import", {"path": str(ROOT / "catalog/sensor-fusion.arxml")})
    shutil.rmtree("/tmp/demo", ignore_errors=True)
    pathlib.Path("/tmp/demo/recordings").mkdir(parents=True)
    shutil.copy(ROOT / "scripts/examples/cycle_check.py", "/tmp/demo")
    # The simulator link keeps the simulator's own time stamps, so gPTP is as sent.
    r._spawn([str(ROOT / "target/debug/ecu-netsim"), "--monitor-port", "5560"], "netsim")
    time.sleep(0.5)
    rpc("capture_start", {"source": {"kind": "sim", "addr": "127.0.0.1:5560"}})
    r.glide(W * 0.55, H * 0.6)
    time.sleep(20)
    if not beat.dry:
        r.start("tour")
    beat("Network: who talks to whom, drawn from the traffic", 0.6)
    r.click("nav-network", after=0.8)
    r.glide(W * 0.4, H * 0.6)
    r.scroll_to("topology-svg", 0.3, 0.5)
    r.hold(0.8)
    r.to("css:[data-testid=topology-node]", speed=0.8)
    r.hold(2.2)
    beat()
    beat("SOME/IP services and their measured cycles")
    r.click("nav-protocols", after=0.6)
    r.click("protocols-nav-someip", after=2.5)
    beat()
    beat("Service discovery: offers, subscriptions, reboots")
    r.click("protocols-nav-sd", after=3.0)
    beat()
    r.glide(W * 0.55, H * 0.6)
    r.scroll_to("text:SD monitor", 0.04, 0.3)
    r.hold(2.0)
    beat("gPTP: the clock tree and every offset")
    r.click("protocols-nav-ptp", after=1.8)
    r.glide(W * 0.55, H * 0.6)
    r.scroll(4)
    r.hold(2.2)
    beat()
    beat("Recorder: record and replay pcapng, Wireshark files too")
    r.click("nav-recorder", after=0.8)
    r.click("appbar-record-switch", after=3.0)
    beat()
    r.click("appbar-record-switch", after=1.2)
    beat()
    beat("Automation: a Python check runs in the app, or an AI agent over MCP")
    r.click("nav-automation", after=0.7)
    r.click("automation-script-path", after=0.2)
    r.type("/tmp/demo/cycle_check.py", delay=35, after=0.3)
    r.click("automation-run-btn", after=3.5)
    beat()
    beat("Settings: capture from an interface, a simulator or a remote host")
    r.click("nav-settings", after=3.0)
    beat()


SCENES = {"main": main, "doip": doip, "tour": tour}

if __name__ == "__main__":
    name, dry = sys.argv[1], "--dry" in sys.argv
    settings("trace", {"protocols.page": "someip"} if name == "tour" else None)
    rig = Rig(str(ROOT / "target/release/radeau"), HOME, OUT)
    try:
        SCENES[name](rig, Beats(rig, dry))
    finally:
        if rig.t0:
            rig.stop()
        rig.close()
