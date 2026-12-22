# Demo videos

Films the running desktop app with a real mouse pointer. Linux, root (network
namespace), `Xvfb openbox xdotool ffmpeg iproute2 webkit2gtk-driver` and
Python with `opencv-python-headless numpy pillow`.

```
npm ci && npm run build
cargo build --release -p radeau --features tauri/custom-protocol
cargo build -p ecu-netsim -p doip-ecu-sim
cd scripts/demo-video
python3 gen_catalog.py /tmp/demo.arxml
./setup.sh ../../target/debug main && python3 film.py main
./setup.sh ../../target/debug doip && python3 film.py doip
ip netns del vehicle; pkill -x ecu-netsim; python3 film.py tour
for v in main doip tour; do python3 render.py $v /tmp/film/out; done
```

`film.py SCENE --dry` rehearses and drops a screenshot per beat in `/tmp/film`.

- **main**: trace, VehicleSpeed, its graph, a request from the rest-bus, the
  graph again. The vehicle is `ecu-netsim` put on a veth pair; its dynamics
  ECU is replaced by `demo_ecu.py`, which reads the HMI's DriverRequest off
  the wire and changes drive mode and acceleration. Without a request it
  stays in Comfort.
- **doip**: `power_on.sh` sends the three vehicle announcements and starts
  `doip-ecu-sim`, which answers the requests (`doip-ecu.json`).
- **tour**: the other views on the Simulator link.

`render.py` adds captions, zooms and a ring at each mouse press. It does not
cut, speed up or repaint anything.
