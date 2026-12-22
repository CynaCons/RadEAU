"""Writes the demo network description: catalog/sensor-fusion.arxml plus a
drive mode in DynamicsState and an HmiControl service that requests it.

  python3 gen_catalog.py OUT.arxml
"""
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
MODES = ["Eco", "Comfort", "Sport"]


def once(text, old, new):
    assert text.count(old) == 1, (text.count(old), old)
    return text.replace(old, new)


def field(name, base, compu):
    return (
        f'<IMPLEMENTATION-DATA-TYPE-ELEMENT><SHORT-NAME>{name}</SHORT-NAME>'
        f'<BASE-TYPE-REF DEST="SW-BASE-TYPE">/BaseTypes/{base}</BASE-TYPE-REF>'
        f'<COMPU-METHOD-REF DEST="COMPU-METHOD">/CompuMethods/{compu}</COMPU-METHOD-REF>'
        "</IMPLEMENTATION-DATA-TYPE-ELEMENT>\n"
    )


def main(out):
    t = (ROOT / "catalog/sensor-fusion.arxml").read_text(encoding="utf-8")
    scales = "".join(
        f'<COMPU-SCALE><LOWER-LIMIT INTERVAL-TYPE="CLOSED">{i}</LOWER-LIMIT>'
        f'<UPPER-LIMIT INTERVAL-TYPE="CLOSED">{i}</UPPER-LIMIT>'
        f"<COMPU-CONST><VT>{m}</VT></COMPU-CONST></COMPU-SCALE>"
        for i, m in enumerate(MODES)
    )
    t = once(
        t,
        "<COMPU-METHOD><SHORT-NAME>Identity</SHORT-NAME>",
        "<COMPU-METHOD><SHORT-NAME>DriveMode_TT</SHORT-NAME><CATEGORY>TEXTTABLE</CATEGORY>"
        f"<COMPU-INTERNAL-TO-PHYS><COMPU-SCALES>{scales}</COMPU-SCALES></COMPU-INTERNAL-TO-PHYS></COMPU-METHOD>\n"
        "<COMPU-METHOD><SHORT-NAME>Identity</SHORT-NAME>",
    )
    accel = t.index("<SHORT-NAME>AccelX</SHORT-NAME>")
    end = t.index("</IMPLEMENTATION-DATA-TYPE-ELEMENT>", accel) + len("</IMPLEMENTATION-DATA-TYPE-ELEMENT>")
    t = t[:end] + "\n" + field("DriveMode", "uint8", "DriveMode_TT") + t[end:]
    t = once(
        t,
        "<IMPLEMENTATION-DATA-TYPE>\n          <SHORT-NAME>FusedTrackList_T</SHORT-NAME>",
        "<IMPLEMENTATION-DATA-TYPE><SHORT-NAME>DriverRequest_T</SHORT-NAME><SUB-ELEMENTS>"
        + field("RequestedMode", "uint8", "DriveMode_TT")
        + field("TorqueLimit", "uint8", "Percent")
        + "</SUB-ELEMENTS></IMPLEMENTATION-DATA-TYPE>\n"
        "<IMPLEMENTATION-DATA-TYPE>\n          <SHORT-NAME>FusedTrackList_T</SHORT-NAME>",
    )
    t = once(
        t,
        "<SERVICE-INTERFACE>\n          <SHORT-NAME>FusedObjects</SHORT-NAME>",
        "<SERVICE-INTERFACE><SHORT-NAME>HmiControl</SHORT-NAME><EVENTS><VARIABLE-DATA-PROTOTYPE>"
        '<SHORT-NAME>DriverRequest</SHORT-NAME><TYPE-TREF DEST="IMPLEMENTATION-DATA-TYPE">/DataTypes/DriverRequest_T</TYPE-TREF>'
        "</VARIABLE-DATA-PROTOTYPE></EVENTS></SERVICE-INTERFACE>\n"
        "<SERVICE-INTERFACE>\n          <SHORT-NAME>FusedObjects</SHORT-NAME>",
    )
    t = once(
        t,
        "<SOMEIP-SERVICE-INTERFACE-DEPLOYMENT>\n          <SHORT-NAME>FusedObjects_Deploy</SHORT-NAME>",
        "<SOMEIP-SERVICE-INTERFACE-DEPLOYMENT><SHORT-NAME>HmiControl_Deploy</SHORT-NAME>"
        '<SERVICE-INTERFACE-REF DEST="SERVICE-INTERFACE">/ServiceInterfaces/HmiControl</SERVICE-INTERFACE-REF>'
        "<SERVICE-INTERFACE-ID>4865</SERVICE-INTERFACE-ID><EVENT-DEPLOYMENTS><SOMEIP-EVENT-DEPLOYMENT>"
        "<SHORT-NAME>DriverRequest</SHORT-NAME>"
        '<EVENT-REF DEST="VARIABLE-DATA-PROTOTYPE">/ServiceInterfaces/HmiControl/DriverRequest</EVENT-REF>'
        "<EVENT-ID>32769</EVENT-ID></SOMEIP-EVENT-DEPLOYMENT></EVENT-DEPLOYMENTS></SOMEIP-SERVICE-INTERFACE-DEPLOYMENT>\n"
        "<SOMEIP-SERVICE-INTERFACE-DEPLOYMENT>\n          <SHORT-NAME>FusedObjects_Deploy</SHORT-NAME>",
    )
    pathlib.Path(out).write_text(t, encoding="utf-8")


main(sys.argv[1])
