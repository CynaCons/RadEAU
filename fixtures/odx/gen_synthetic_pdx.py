#!/usr/bin/env python3
"""Writes the synthetic ODX-D fixtures the radeau-diagdb tests read
(PLAN v0.1.34, DG-040..042). Every name, address and value is invented here
and shaped like a CANdelaStudio / ODXStudio PDX export. Edit this script, not
the outputs, then run:

    python3 fixtures/odx/gen_synthetic_pdx.py

Outputs (next to this script):
  synthetic-bcm.pdx        ODX 2.2 PDX: comparam subsets (.odx-cs), a
                           protocol, a functional group, base variant BCM and
                           ECU variant BCM_HW2_SW5, DID table, structures, all
                           four length kinds, units, linear and text-table
                           compu methods, session and security state charts,
                           comparam refs with P2/P2*/S3 and DoIP addresses.
  synthetic-bcm-201.odx-d  ODX 2.0.1 bare file, comparams with <VALUE> and no
                           comparam subset (names taken from the ID-REF).
  synthetic-nocp.odx-d     ODX 2.2 bare file without any comparam: timings and
                           addresses must come out null.
  broken-refs.odx-d        dangling REQUEST-REF, DOP-REF, PARENT-REF and
                           STATE ref: each must produce a diagnostic while the
                           rest still imports.
"""
import pathlib
import zipfile

HERE = pathlib.Path(__file__).resolve().parent
XSI = 'xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"'


class X:
    """Tiny indenting XML writer."""

    def __init__(self):
        self.out = ['<?xml version="1.0" encoding="UTF-8"?>']
        self.ind = 0

    def w(self, s):
        self.out.append("  " * self.ind + s)

    def open(self, tag, **attrs):
        self.w(f"<{tag}{fmt(attrs)}>")
        self.ind += 1

    def close(self, tag):
        self.ind -= 1
        self.w(f"</{tag}>")

    def leaf(self, tag, text=None, **attrs):
        if text is None:
            self.w(f"<{tag}{fmt(attrs)}/>")
        else:
            self.w(f"<{tag}{fmt(attrs)}>{text}</{tag}>")

    def text(self):
        return "\n".join(self.out) + "\n"


def fmt(attrs):
    s = ""
    for k, v in attrs.items():
        k = k.replace("__", ":").replace("_", "-")
        s += f' {k}="{v}"'
    return s


# --------------------------------------------------------------------------
# Comparam subsets (.odx-cs), like the ASAM/ISO subsets a tool ships.
# Timing comparams are in microseconds.
COMPARAM_SUBSETS = {
    "ISO_14229_5_on_ISO_13400_2": [
        ("CP_P2Max", "TIMING", "50000"),
        ("CP_P2Star", "TIMING", "5000000"),
        ("CP_S3Server", "TIMING", "5000000"),
        ("CP_TesterPresentTime", "TIMING", "2000000"),
    ],
    "ISO_13400_2_DIS_2015": [
        ("CP_DoIPLogicalGatewayAddress", "COM", "0"),
        ("CP_DoIPLogicalEcuAddress", "COM", "0"),
        ("CP_DoIPLogicalFunctionalAddress", "COM", "57344"),
        ("CP_DoIPLogicalTesterAddress", "COM", "3712"),
    ],
}


def comparam_subset(name, params):
    x = X()
    x.open("ODX", MODEL_VERSION="2.2.0", **{"xmlns__xsi": "http://www.w3.org/2001/XMLSchema-instance"})
    x.open("COMPARAM-SUBSET", ID=f"CPS.{name}", CATEGORY="APPLICATION")
    x.leaf("SHORT-NAME", name)
    x.open("COMPARAMS")
    for cp, cls, default in params:
        x.open("COMPARAM", ID=f"{name}.{cp}", PARAM_CLASS=cls, CPTYPE="STANDARD", CPUSAGE="ECU-COMM")
        x.leaf("SHORT-NAME", cp)
        x.leaf("PHYSICAL-DEFAULT-VALUE", default)
        x.leaf("DATA-OBJECT-PROP-REF", ID_REF=f"{name}.DOP_UINT32")
        x.close("COMPARAM")
    x.close("COMPARAMS")
    x.open("DATA-OBJECT-PROPS")
    x.open("DATA-OBJECT-PROP", ID=f"{name}.DOP_UINT32")
    x.leaf("SHORT-NAME", "DOP_UINT32")
    x.open("COMPU-METHOD")
    x.leaf("CATEGORY", "IDENTICAL")
    x.close("COMPU-METHOD")
    x.open("DIAG-CODED-TYPE", BASE_DATA_TYPE="A_UINT32", **{"xsi__type": "STANDARD-LENGTH-TYPE"})
    x.leaf("BIT-LENGTH", "32")
    x.close("DIAG-CODED-TYPE")
    x.leaf("PHYSICAL-TYPE", BASE_DATA_TYPE="A_UINT32")
    x.close("DATA-OBJECT-PROP")
    x.close("DATA-OBJECT-PROPS")
    x.close("COMPARAM-SUBSET")
    x.close("ODX")
    return x.text()


# --------------------------------------------------------------------------
# Diagnostic layer writer helpers


def coded(x, name, pos, value, bits=8, semantic=None, bitpos=None):
    attrs = {"xsi__type": "CODED-CONST"}
    if semantic:
        attrs["SEMANTIC"] = semantic
    x.open("PARAM", **attrs)
    x.leaf("SHORT-NAME", name)
    x.leaf("BYTE-POSITION", str(pos))
    if bitpos is not None:
        x.leaf("BIT-POSITION", str(bitpos))
    x.leaf("CODED-VALUE", str(value))
    x.open("DIAG-CODED-TYPE", BASE_DATA_TYPE="A_UINT32", **{"xsi__type": "STANDARD-LENGTH-TYPE"})
    x.leaf("BIT-LENGTH", str(bits))
    x.close("DIAG-CODED-TYPE")
    x.close("PARAM")


def value(x, name, pos, dop, semantic="DATA", bitpos=None, long_name=None, param_id=None, ptype="VALUE"):
    attrs = {"xsi__type": ptype, "SEMANTIC": semantic}
    if param_id:
        attrs = {"ID": param_id, **attrs}
    x.open("PARAM", **attrs)
    x.leaf("SHORT-NAME", name)
    if long_name:
        x.leaf("LONG-NAME", long_name)
    if pos is not None:
        x.leaf("BYTE-POSITION", str(pos))
    if bitpos is not None:
        x.leaf("BIT-POSITION", str(bitpos))
    x.leaf("DOP-REF", ID_REF=dop)
    x.close("PARAM")


def matching(x, name, pos, req_pos, length):
    x.open("PARAM", SEMANTIC="SERVICEIDRQ", **{"xsi__type": "MATCHING-REQUEST-PARAM"})
    x.leaf("SHORT-NAME", name)
    x.leaf("BYTE-POSITION", str(pos))
    x.leaf("REQUEST-BYTE-POS", str(req_pos))
    x.leaf("BYTE-LENGTH", str(length))
    x.close("PARAM")


def dop_std(x, ident, bits, base="A_UINT32", compu="IDENTICAL", unit=None, scales=None, phys="A_UINT32", encoding=None):
    x.open("DATA-OBJECT-PROP", ID=ident)
    x.leaf("SHORT-NAME", ident.split(".")[-1])
    x.open("COMPU-METHOD")
    x.leaf("CATEGORY", compu)
    if scales is not None:
        x.open("COMPU-INTERNAL-TO-PHYS")
        x.open("COMPU-SCALES")
        for sc in scales:
            x.open("COMPU-SCALE")
            if compu == "TEXTTABLE":
                lo, hi, vt = sc
                x.leaf("LOWER-LIMIT", str(lo))
                x.leaf("UPPER-LIMIT", str(hi))
                x.open("COMPU-CONST")
                x.leaf("VT", vt)
                x.close("COMPU-CONST")
            else:
                num, den = sc
                x.open("COMPU-RATIONAL-COEFFS")
                x.open("COMPU-NUMERATOR")
                for v in num:
                    x.leaf("V", str(v))
                x.close("COMPU-NUMERATOR")
                x.open("COMPU-DENOMINATOR")
                x.leaf("V", str(den))
                x.close("COMPU-DENOMINATOR")
                x.close("COMPU-RATIONAL-COEFFS")
            x.close("COMPU-SCALE")
        x.close("COMPU-SCALES")
        x.close("COMPU-INTERNAL-TO-PHYS")
    x.close("COMPU-METHOD")
    extra = {}
    if encoding:
        extra["BASE_TYPE_ENCODING"] = encoding
    x.open("DIAG-CODED-TYPE", BASE_DATA_TYPE=base, **extra, **{"xsi__type": "STANDARD-LENGTH-TYPE"})
    x.leaf("BIT-LENGTH", str(bits))
    x.close("DIAG-CODED-TYPE")
    x.leaf("PHYSICAL-TYPE", BASE_DATA_TYPE=phys)
    if unit:
        x.leaf("UNIT-REF", ID_REF=unit)
    x.close("DATA-OBJECT-PROP")


def dop_kind(x, ident, kind, base, children, attrs=None):
    """A DOP whose coded type is MIN-MAX, LEADING-LENGTH-INFO or PARAM-LENGTH-INFO."""
    x.open("DATA-OBJECT-PROP", ID=ident)
    x.leaf("SHORT-NAME", ident.split(".")[-1])
    x.open("COMPU-METHOD")
    x.leaf("CATEGORY", "IDENTICAL")
    x.close("COMPU-METHOD")
    x.open("DIAG-CODED-TYPE", BASE_DATA_TYPE=base, **(attrs or {}), **{"xsi__type": kind})
    for tag, val, a in children:
        x.leaf(tag, val, **a)
    x.close("DIAG-CODED-TYPE")
    x.leaf("PHYSICAL-TYPE", BASE_DATA_TYPE=base)
    x.close("DATA-OBJECT-PROP")


NRCS = [
    (0x10, "generalReject"),
    (0x11, "serviceNotSupported"),
    (0x12, "subFunctionNotSupported"),
    (0x13, "incorrectMessageLengthOrInvalidFormat"),
    (0x22, "conditionsNotCorrect"),
    (0x31, "requestOutOfRange"),
    (0x33, "securityAccessDenied"),
    (0x35, "invalidKey"),
    (0x78, "requestCorrectlyReceivedResponsePending"),
    (0x7F, "serviceNotSupportedInActiveSession"),
]


class Svc:
    """One diagnostic service: request, positive and negative response."""

    def __init__(self, ident, name, long_name, request, pos, neg=True, pre=(), trans=(), addressing=None, semantic="DATA", desc=None):
        self.ident, self.name, self.long_name = ident, name, long_name
        self.request, self.pos, self.neg = request, pos, neg
        self.pre, self.trans, self.addressing, self.semantic, self.desc = pre, trans, addressing, semantic, desc


def write_layer(x, tag, ident, name, long_name, *, ddds=None, services=(), parents=(), state_charts=None, comparams=(), cp_tag="SIMPLE-VALUE", diag_comm_refs=(), global_neg=False):
    x.open(tag, ID=ident)
    x.leaf("SHORT-NAME", name)
    x.leaf("LONG-NAME", long_name)
    if ddds:
        x.open("DIAG-DATA-DICTIONARY-SPEC")
        ddds(x)
        x.close("DIAG-DATA-DICTIONARY-SPEC")
    if services or diag_comm_refs:
        x.open("DIAG-COMMS")
        for r in diag_comm_refs:
            x.leaf("DIAG-COMM-REF", ID_REF=r)
        for s in services:
            attrs = {"ID": s.ident, "SEMANTIC": s.semantic}
            if s.addressing:
                attrs["ADDRESSING"] = s.addressing
            x.open("DIAG-SERVICE", **attrs)
            x.leaf("SHORT-NAME", s.name)
            x.leaf("LONG-NAME", s.long_name)
            if s.desc:
                x.open("DESC")
                x.leaf("p", s.desc)
                x.close("DESC")
            if s.pre:
                x.open("PRE-CONDITION-STATE-REFS")
                for p in s.pre:
                    x.leaf("PRE-CONDITION-STATE-REF", ID_REF=p)
                x.close("PRE-CONDITION-STATE-REFS")
            if s.trans:
                x.open("STATE-TRANSITION-REFS")
                for t in s.trans:
                    x.leaf("STATE-TRANSITION-REF", ID_REF=t)
                x.close("STATE-TRANSITION-REFS")
            x.leaf("REQUEST-REF", ID_REF=f"RQ.{s.ident}")
            if s.pos is not None:
                x.open("POS-RESPONSE-REFS")
                x.leaf("POS-RESPONSE-REF", ID_REF=f"PR.{s.ident}")
                x.close("POS-RESPONSE-REFS")
            if s.neg:
                x.open("NEG-RESPONSE-REFS")
                x.leaf("NEG-RESPONSE-REF", ID_REF=f"{ident}.NR.Generic")
                x.close("NEG-RESPONSE-REFS")
            x.close("DIAG-SERVICE")
        x.close("DIAG-COMMS")
    if services:
        x.open("REQUESTS")
        for s in services:
            x.open("REQUEST", ID=f"RQ.{s.ident}")
            x.leaf("SHORT-NAME", f"RQ_{s.name}")
            x.open("PARAMS")
            s.request(x)
            x.close("PARAMS")
            x.close("REQUEST")
        x.close("REQUESTS")
        x.open("POS-RESPONSES")
        for s in services:
            if s.pos is None:
                continue
            x.open("POS-RESPONSE", ID=f"PR.{s.ident}")
            x.leaf("SHORT-NAME", f"PR_{s.name}")
            x.open("PARAMS")
            s.pos(x)
            x.close("PARAMS")
            x.close("POS-RESPONSE")
        x.close("POS-RESPONSES")
        x.open("NEG-RESPONSES")
        x.open("NEG-RESPONSE", ID=f"{ident}.NR.Generic")
        x.leaf("SHORT-NAME", "NR_Generic")
        x.open("PARAMS")
        coded(x, "SID_NR", 0, 0x7F, semantic="SERVICE-ID")
        matching(x, "SIDRQ_NR", 1, 0, 1)
        value(x, "NRC", 2, f"{ident}.DOP_NRC", semantic="SUBFUNCTION")
        x.close("PARAMS")
        x.close("NEG-RESPONSE")
        x.close("NEG-RESPONSES")
    if global_neg:
        x.open("GLOBAL-NEG-RESPONSES")
        x.open("GLOBAL-NEG-RESPONSE", ID=f"{ident}.GNR")
        x.leaf("SHORT-NAME", "GNR_Generic")
        x.open("PARAMS")
        coded(x, "SID_NR", 0, 0x7F, semantic="SERVICE-ID")
        matching(x, "SIDRQ_NR", 1, 0, 1)
        x.open("PARAM", SEMANTIC="SUBFUNCTION", **{"xsi__type": "NRC-CONST"})
        x.leaf("SHORT-NAME", "NRC_Busy")
        x.leaf("BYTE-POSITION", "2")
        x.open("CODED-VALUES")
        x.leaf("CODED-VALUE", "33")
        x.leaf("CODED-VALUE", "120")
        x.close("CODED-VALUES")
        x.open("DIAG-CODED-TYPE", BASE_DATA_TYPE="A_UINT32", **{"xsi__type": "STANDARD-LENGTH-TYPE"})
        x.leaf("BIT-LENGTH", "8")
        x.close("DIAG-CODED-TYPE")
        x.close("PARAM")
        x.close("PARAMS")
        x.close("GLOBAL-NEG-RESPONSE")
        x.close("GLOBAL-NEG-RESPONSES")
    if state_charts:
        state_charts(x)
    if comparams:
        x.open("COMPARAM-REFS")
        for ref, docref, val in comparams:
            attrs = {"ID_REF": ref}
            if docref:
                attrs.update(DOCREF=docref, DOCTYPE="COMPARAM-SUBSET")
            x.open("COMPARAM-REF", **attrs)
            x.leaf(cp_tag, str(val))
            x.close("COMPARAM-REF")
        x.close("COMPARAM-REFS")
    if parents:
        x.open("PARENT-REFS")
        for ref, ptype, not_inherited in parents:
            x.open("PARENT-REF", ID_REF=ref, **{"xsi__type": ptype})
            if not_inherited:
                x.open("NOT-INHERITED-DIAG-COMMS")
                for sn in not_inherited:
                    x.open("NOT-INHERITED-DIAG-COMM")
                    x.leaf("DIAG-COMM-SNREF", SHORT_NAME=sn)
                    x.close("NOT-INHERITED-DIAG-COMM")
                x.close("NOT-INHERITED-DIAG-COMMS")
            x.close("PARENT-REF")
        x.close("PARENT-REFS")
    x.close(tag)


def nrc_dop(x, layer):
    dop_std(x, f"{layer}.DOP_NRC", 8, compu="TEXTTABLE", scales=[(c, c, n) for c, n in NRCS], phys="A_UNICODE2STRING")


# --------------------------------------------------------------------------
# The synthetic body control module


def bcm_ddds(x):
    x.open("DATA-OBJECT-PROPS")
    nrc_dop(x, "BV.BCM")
    dop_std(x, "BV.BCM.DOP_UINT8", 8)
    dop_std(x, "BV.BCM.DOP_UINT16", 16)
    dop_std(x, "BV.BCM.DOP_UINT32", 32)
    dop_std(x, "BV.BCM.DOP_ASCII17", 136, base="A_ASCIISTRING", phys="A_UNICODE2STRING")
    dop_std(x, "BV.BCM.DOP_Speed", 16, compu="LINEAR", unit="BV.BCM.UNIT_kmh", scales=[((0, "0.01"), 1)], phys="A_FLOAT64")
    dop_std(x, "BV.BCM.DOP_Voltage", 8, compu="LINEAR", unit="BV.BCM.UNIT_V", scales=[((0, "0.1"), 1)], phys="A_FLOAT64")
    dop_std(x, "BV.BCM.DOP_Temp", 8, compu="LINEAR", unit="BV.BCM.UNIT_degC", scales=[((-40, 1), 1)], base="A_UINT32", phys="A_FLOAT64")
    dop_std(x, "BV.BCM.DOP_Session", 8, compu="TEXTTABLE", scales=[(1, 1, "Default"), (2, 2, "Programming"), (3, 3, "Extended")], phys="A_UNICODE2STRING")
    dop_std(x, "BV.BCM.DOP_DoorState", 2, compu="TEXTTABLE", scales=[(0, 0, "Closed"), (1, 1, "Ajar"), (2, 2, "Open")], phys="A_UNICODE2STRING")
    dop_std(x, "BV.BCM.DOP_Bit", 1)
    dop_std(x, "BV.BCM.DOP_Counter", 16, base="A_INT32", encoding="2C", phys="A_INT32")
    dop_std(x, "BV.BCM.DOP_Rational", 16, compu="RAT-FUNC", phys="A_FLOAT64")
    dop_kind(x, "BV.BCM.DOP_SerialZT", "MIN-MAX-LENGTH-TYPE", "A_ASCIISTRING", [("MAX-LENGTH", "20", {}), ("MIN-LENGTH", "4", {})], {"TERMINATION": "ZERO"})
    dop_kind(x, "BV.BCM.DOP_MemAddress", "LEADING-LENGTH-INFO-TYPE", "A_BYTEFIELD", [("BIT-LENGTH", "8", {})])
    dop_kind(x, "BV.BCM.DOP_Certificate", "PARAM-LENGTH-INFO-TYPE", "A_BYTEFIELD", [("LENGTH-KEY-REF", None, {"ID_REF": "BV.BCM.LK.CertLen"})])
    dop_kind(x, "BV.BCM.DOP_Bytes", "MIN-MAX-LENGTH-TYPE", "A_BYTEFIELD", [("MAX-LENGTH", "4096", {}), ("MIN-LENGTH", "0", {})], {"TERMINATION": "END-OF-PDU"})
    x.close("DATA-OBJECT-PROPS")
    x.open("STRUCTURES")
    x.open("STRUCTURE", ID="BV.BCM.STRUCT_Battery")
    x.leaf("SHORT-NAME", "STRUCT_Battery")
    x.leaf("BYTE-SIZE", "3")
    x.open("PARAMS")
    value(x, "Voltage", 0, "BV.BCM.DOP_Voltage", long_name="Battery voltage")
    value(x, "Current", 1, "BV.BCM.DOP_UINT16", long_name="Battery current")
    x.close("PARAMS")
    x.close("STRUCTURE")
    x.open("STRUCTURE", ID="BV.BCM.STRUCT_OutsideTemp")
    x.leaf("SHORT-NAME", "STRUCT_OutsideTemp")
    x.open("PARAMS")
    value(x, "OutsideTemperature", 0, "BV.BCM.DOP_Temp", long_name="Outside temperature")
    x.close("PARAMS")
    x.close("STRUCTURE")
    x.open("STRUCTURE", ID="BV.BCM.STRUCT_Doors")
    x.leaf("SHORT-NAME", "STRUCT_Doors")
    x.leaf("BYTE-SIZE", "1")
    x.open("PARAMS")
    value(x, "DriverDoor", 0, "BV.BCM.DOP_DoorState", bitpos=0)
    value(x, "PassengerDoor", 0, "BV.BCM.DOP_DoorState", bitpos=2)
    value(x, "TrunkOpen", 0, "BV.BCM.DOP_Bit", bitpos=4)
    x.open("PARAM", **{"xsi__type": "RESERVED"})
    x.leaf("SHORT-NAME", "Reserved")
    x.leaf("BYTE-POSITION", "0")
    x.leaf("BIT-POSITION", "5")
    x.leaf("BIT-LENGTH", "3")
    x.close("PARAM")
    x.close("PARAMS")
    x.close("STRUCTURE")
    x.close("STRUCTURES")
    x.open("UNIT-SPEC")
    x.open("UNITS")
    for ident, disp in (("UNIT_kmh", "km/h"), ("UNIT_V", "V"), ("UNIT_degC", "°C")):
        x.open("UNIT", ID=f"BV.BCM.{ident}")
        x.leaf("SHORT-NAME", ident)
        x.leaf("DISPLAY-NAME", disp)
        x.close("UNIT")
    x.close("UNITS")
    x.close("UNIT-SPEC")
    x.open("TABLES")
    x.open("TABLE", ID="BV.BCM.TAB_Measurements", SEMANTIC="DATA")
    x.leaf("SHORT-NAME", "TAB_Measurements")
    x.leaf("KEY-LABEL", "DID")
    x.leaf("STRUCT-LABEL", "Data")
    x.leaf("KEY-DOP-REF", ID_REF="BV.BCM.DOP_UINT16")
    for ident, name, key, struct in (
        ("TR_Battery", "BatteryStatus", 0x0101, "BV.BCM.STRUCT_Battery"),
        ("TR_OutsideTemp", "OutsideTemperature", 0x0102, "BV.BCM.STRUCT_OutsideTemp"),
        ("TR_Doors", "DoorStatus", 0x0103, "BV.BCM.STRUCT_Doors"),
    ):
        x.open("TABLE-ROW", ID=f"BV.BCM.{ident}")
        x.leaf("SHORT-NAME", name)
        x.leaf("LONG-NAME", name.replace("Status", " status").replace("Temperature", " temperature"))
        x.leaf("KEY", str(key))
        x.leaf("STRUCTURE-REF", ID_REF=struct)
        x.close("TABLE-ROW")
    x.close("TABLE")
    x.close("TABLES")


def bcm_state_charts(x):
    x.open("STATE-CHARTS")
    x.open("STATE-CHART", ID="BV.BCM.SC_Session")
    x.leaf("SHORT-NAME", "Session")
    x.leaf("SEMANTIC", "SESSION")
    x.open("STATE-TRANSITIONS")
    for src in ("Default", "Programming", "Extended"):
        for dst in ("Default", "Programming", "Extended"):
            x.open("STATE-TRANSITION", ID=f"BV.BCM.ST_{src}_{dst}")
            x.leaf("SHORT-NAME", f"{src}_{dst}")
            x.leaf("SOURCE-SNREF", SHORT_NAME=src)
            x.leaf("TARGET-SNREF", SHORT_NAME=dst)
            x.close("STATE-TRANSITION")
    x.close("STATE-TRANSITIONS")
    x.leaf("START-STATE-SNREF", SHORT_NAME="Default")
    x.open("STATES")
    for s in ("Default", "Programming", "Extended"):
        x.open("STATE", ID=f"BV.BCM.S_{s}")
        x.leaf("SHORT-NAME", s)
        x.close("STATE")
    x.close("STATES")
    x.close("STATE-CHART")
    x.open("STATE-CHART", ID="BV.BCM.SC_Security")
    x.leaf("SHORT-NAME", "SecurityAccess")
    x.leaf("SEMANTIC", "SECURITY")
    x.open("STATE-TRANSITIONS")
    x.open("STATE-TRANSITION", ID="BV.BCM.ST_Locked_Level1")
    x.leaf("SHORT-NAME", "Locked_Level1")
    x.leaf("SOURCE-SNREF", SHORT_NAME="Locked")
    x.leaf("TARGET-SNREF", SHORT_NAME="Level1")
    x.close("STATE-TRANSITION")
    x.open("STATE-TRANSITION", ID="BV.BCM.ST_Locked_Level3")
    x.leaf("SHORT-NAME", "Locked_Level3")
    x.leaf("SOURCE-SNREF", SHORT_NAME="Locked")
    x.leaf("TARGET-SNREF", SHORT_NAME="Level3")
    x.close("STATE-TRANSITION")
    x.close("STATE-TRANSITIONS")
    x.leaf("START-STATE-SNREF", SHORT_NAME="Locked")
    x.open("STATES")
    for s in ("Locked", "Level1", "Level3"):
        x.open("STATE", ID=f"BV.BCM.S_{s}")
        x.leaf("SHORT-NAME", s)
        x.close("STATE")
    x.close("STATES")
    x.close("STATE-CHART")
    x.close("STATE-CHARTS")


def sid(v):
    return lambda x: coded(x, "SID_RQ", 0, v, semantic="SERVICE-ID")


def seq(*fs):
    def run(x):
        for f in fs:
            f(x)
    return run


def did_read(ident, name, long_name, did, dop, param, desc=None):
    return Svc(
        ident, name, long_name,
        seq(sid(0x22), lambda x: coded(x, "DataIdentifier", 1, did, 16, semantic="ID")),
        seq(lambda x: coded(x, "SID_PR", 0, 0x62, semantic="SERVICE-ID"),
            lambda x: coded(x, "DataIdentifier", 1, did, 16, semantic="ID"),
            lambda x: value(x, param, 3, dop)),
        desc=desc,
    )


EXT = "BV.BCM.S_Extended"
PROG = "BV.BCM.S_Programming"
L1 = "BV.BCM.S_Level1"


def bcm_services():
    s = []
    for sub, state in ((1, "Default"), (2, "Programming"), (3, "Extended")):
        s.append(Svc(
            f"BV.BCM.DS_Session_{state}", f"DiagnosticSessionControl_{state}", f"Start {state} Session",
            seq(sid(0x10), lambda x, sub=sub: coded(x, "SubFunction", 1, sub, semantic="SUBFUNCTION")),
            seq(lambda x: coded(x, "SID_PR", 0, 0x50, semantic="SERVICE-ID"),
                lambda x, sub=sub: coded(x, "SubFunction", 1, sub, semantic="SUBFUNCTION"),
                lambda x: value(x, "P2ServerMax", 2, "BV.BCM.DOP_UINT16"),
                lambda x: value(x, "P2StarServerMax", 4, "BV.BCM.DOP_UINT16")),
            trans=[f"BV.BCM.ST_{src}_{state}" for src in ("Default", "Programming", "Extended")],
            semantic="SESSION",
        ))
    s.append(Svc(
        "BV.BCM.DS_HardReset", "ECUReset_HardReset", "Hard Reset",
        seq(sid(0x11), lambda x: coded(x, "ResetType", 1, 1, semantic="SUBFUNCTION")),
        seq(lambda x: coded(x, "SID_PR", 0, 0x51, semantic="SERVICE-ID"),
            lambda x: coded(x, "ResetType", 1, 1, semantic="SUBFUNCTION")),
        pre=[EXT], semantic="ECU-RESET",
    ))
    s.append(Svc(
        "BV.BCM.DS_RequestSeed_L1", "SecurityAccess_RequestSeed_Level1", "Request Seed Level 1",
        seq(sid(0x27), lambda x: coded(x, "SecurityAccessType", 1, 1, semantic="SUBFUNCTION")),
        seq(lambda x: coded(x, "SID_PR", 0, 0x67, semantic="SERVICE-ID"),
            lambda x: coded(x, "SecurityAccessType", 1, 1, semantic="SUBFUNCTION"),
            lambda x: value(x, "Seed", 2, "BV.BCM.DOP_UINT32")),
        pre=[EXT], semantic="SECURITY",
    ))
    s.append(Svc(
        "BV.BCM.DS_SendKey_L1", "SecurityAccess_SendKey_Level1", "Send Key Level 1",
        seq(sid(0x27), lambda x: coded(x, "SecurityAccessType", 1, 2, semantic="SUBFUNCTION"),
            lambda x: value(x, "Key", 2, "BV.BCM.DOP_UINT32")),
        seq(lambda x: coded(x, "SID_PR", 0, 0x67, semantic="SERVICE-ID"),
            lambda x: coded(x, "SecurityAccessType", 1, 2, semantic="SUBFUNCTION")),
        pre=[EXT], trans=["BV.BCM.ST_Locked_Level1"], semantic="SECURITY",
    ))
    s.append(Svc(
        "BV.BCM.DS_RequestSeed_L3", "SecurityAccess_RequestSeed_Level3", "Request Seed Level 3",
        seq(sid(0x27), lambda x: coded(x, "SecurityAccessType", 1, 5, semantic="SUBFUNCTION")),
        seq(lambda x: coded(x, "SID_PR", 0, 0x67, semantic="SERVICE-ID"),
            lambda x: coded(x, "SecurityAccessType", 1, 5, semantic="SUBFUNCTION"),
            lambda x: value(x, "Seed", 2, "BV.BCM.DOP_UINT32")),
        pre=[PROG], semantic="SECURITY",
    ))
    s.append(Svc(
        "BV.BCM.DS_SendKey_L3", "SecurityAccess_SendKey_Level3", "Send Key Level 3",
        seq(sid(0x27), lambda x: coded(x, "SecurityAccessType", 1, 6, semantic="SUBFUNCTION"),
            lambda x: value(x, "Key", 2, "BV.BCM.DOP_UINT32")),
        seq(lambda x: coded(x, "SID_PR", 0, 0x67, semantic="SERVICE-ID"),
            lambda x: coded(x, "SecurityAccessType", 1, 6, semantic="SUBFUNCTION")),
        pre=[PROG], trans=["BV.BCM.ST_Locked_Level3"], semantic="SECURITY",
    ))
    s.append(did_read("BV.BCM.DS_Read_VIN", "VIN_Read", "Read Vehicle Identification Number", 0xF190, "BV.BCM.DOP_ASCII17", "VIN",
                      desc="Reads the 17-character VIN stored in the BCM."))
    s.append(did_read("BV.BCM.DS_Read_ActiveSession", "ActiveDiagnosticSession_Read", "Read Active Diagnostic Session", 0xF186, "BV.BCM.DOP_Session", "ActiveSession"))
    s.append(did_read("BV.BCM.DS_Read_Serial", "EcuSerialNumber_Read", "Read ECU Serial Number", 0xF18C, "BV.BCM.DOP_SerialZT", "SerialNumber"))
    s.append(did_read("BV.BCM.DS_Read_Speed", "VehicleSpeed_Read", "Read Vehicle Speed", 0x0100, "BV.BCM.DOP_Speed", "VehicleSpeed"))
    s.append(did_read("BV.BCM.DS_Read_Counter", "WakeupCounter_Read", "Read Wake-up Counter", 0x0110, "BV.BCM.DOP_Counter", "WakeupCounter"))
    s.append(did_read("BV.BCM.DS_Read_Rational", "LightSensorCurve_Read", "Read Light Sensor Curve", 0x0111, "BV.BCM.DOP_Rational", "LightSensor"))
    s.append(Svc(
        "BV.BCM.DS_Write_VIN", "VIN_Write", "Write Vehicle Identification Number",
        seq(sid(0x2E), lambda x: coded(x, "DataIdentifier", 1, 0xF190, 16, semantic="ID"),
            lambda x: value(x, "VIN", 3, "BV.BCM.DOP_ASCII17")),
        seq(lambda x: coded(x, "SID_PR", 0, 0x6E, semantic="SERVICE-ID"),
            lambda x: coded(x, "DataIdentifier", 1, 0xF190, 16, semantic="ID")),
        pre=[EXT, L1],
    ))
    # Multiplexed read through the DID table (TABLE-KEY + TABLE-STRUCT).
    s.append(Svc(
        "BV.BCM.DS_Read_Measurements", "ReadDataByIdentifier_Measurements", "Read Measurement Data",
        seq(sid(0x22), lambda x: value(x, "DID", 1, "", param_id="BV.BCM.TK.Rq", ptype="TABLE-KEY")),
        seq(lambda x: coded(x, "SID_PR", 0, 0x62, semantic="SERVICE-ID"),
            lambda x: value(x, "DID", 1, "", param_id="BV.BCM.TK.Pr", ptype="TABLE-KEY"),
            lambda x: table_struct(x, "Data", 3, "BV.BCM.TK.Pr")),
    ))
    s.append(Svc(
        "BV.BCM.DS_Erase", "RoutineControl_EraseMemory_Start", "Start Routine Erase Memory",
        seq(sid(0x31), lambda x: coded(x, "RoutineControlType", 1, 1, semantic="SUBFUNCTION"),
            lambda x: coded(x, "RoutineIdentifier", 2, 0xFF00, 16, semantic="ID"),
            lambda x: value(x, "MemoryAddress", 4, "BV.BCM.DOP_MemAddress")),
        seq(lambda x: coded(x, "SID_PR", 0, 0x71, semantic="SERVICE-ID"),
            lambda x: coded(x, "RoutineControlType", 1, 1, semantic="SUBFUNCTION"),
            lambda x: coded(x, "RoutineIdentifier", 2, 0xFF00, 16, semantic="ID"),
            lambda x: value(x, "RoutineStatus", 4, "BV.BCM.DOP_UINT8")),
        pre=[PROG, "BV.BCM.S_Level3"], semantic="ROUTINE",
    ))
    s.append(Svc(
        "BV.BCM.DS_SelfTest", "RoutineControl_SelfTest_Results", "Request Self Test Results",
        seq(sid(0x31), lambda x: coded(x, "RoutineControlType", 1, 3, semantic="SUBFUNCTION"),
            lambda x: coded(x, "RoutineIdentifier", 2, 0x0201, 16, semantic="ID")),
        seq(lambda x: coded(x, "SID_PR", 0, 0x71, semantic="SERVICE-ID"),
            lambda x: coded(x, "RoutineControlType", 1, 3, semantic="SUBFUNCTION"),
            lambda x: coded(x, "RoutineIdentifier", 2, 0x0201, 16, semantic="ID"),
            lambda x: value(x, "Result", 4, "BV.BCM.DOP_UINT8")),
        pre=[EXT], semantic="ROUTINE",
    ))
    s.append(Svc(
        "BV.BCM.DS_Auth_VerifyCert", "Authentication_VerifyCertificateUnidirectional", "Verify Certificate Unidirectional",
        seq(sid(0x29), lambda x: coded(x, "AuthenticationTask", 1, 1, semantic="SUBFUNCTION"),
            lambda x: value(x, "CommunicationConfiguration", 2, "BV.BCM.DOP_UINT8"),
            lambda x: value(x, "LengthOfCertificateClient", 3, "BV.BCM.DOP_UINT16", param_id="BV.BCM.LK.CertLen", ptype="LENGTH-KEY"),
            lambda x: value(x, "CertificateClient", 5, "BV.BCM.DOP_Certificate")),
        seq(lambda x: coded(x, "SID_PR", 0, 0x69, semantic="SERVICE-ID"),
            lambda x: coded(x, "AuthenticationTask", 1, 1, semantic="SUBFUNCTION"),
            lambda x: value(x, "ReturnValue", 2, "BV.BCM.DOP_UINT8"),
            lambda x: value(x, "ChallengeServer", 3, "BV.BCM.DOP_Bytes")),
        pre=[EXT], semantic="SECURITY",
        desc="Agents pass the certificate from their backend as raw bytes.",
    ))
    s.append(Svc(
        "BV.BCM.DS_DTC_ByStatus", "ReadDTCInformation_ReportDTCByStatusMask", "Report DTC By Status Mask",
        seq(sid(0x19), lambda x: coded(x, "ReportType", 1, 2, semantic="SUBFUNCTION"),
            lambda x: value(x, "DTCStatusMask", 2, "BV.BCM.DOP_UINT8")),
        seq(lambda x: coded(x, "SID_PR", 0, 0x59, semantic="SERVICE-ID"),
            lambda x: coded(x, "ReportType", 1, 2, semantic="SUBFUNCTION"),
            lambda x: value(x, "DTCStatusAvailabilityMask", 2, "BV.BCM.DOP_UINT8"),
            lambda x: value(x, "DTCAndStatusRecord", 3, "BV.BCM.DOP_Bytes")),
        semantic="FAULTREAD",
    ))
    s.append(Svc(
        "BV.BCM.DS_CommControl", "CommunicationControl_DisableRxAndTx", "Disable Rx And Tx",
        seq(sid(0x28), lambda x: coded(x, "ControlType", 1, 3, semantic="SUBFUNCTION"),
            lambda x: phys_const(x, "CommunicationType", 2, "1", "BV.BCM.DOP_UINT8")),
        seq(lambda x: coded(x, "SID_PR", 0, 0x68, semantic="SERVICE-ID"),
            lambda x: coded(x, "ControlType", 1, 3, semantic="SUBFUNCTION")),
        pre=[EXT], semantic="COMMUNICATION",
    ))
    s.append(Svc(
        "BV.BCM.DS_DoorStatus", "DoorStatus_Read", "Read Door Status",
        seq(sid(0x22), lambda x: coded(x, "DataIdentifier", 1, 0x0103, 16, semantic="ID")),
        seq(lambda x: coded(x, "SID_PR", 0, 0x62, semantic="SERVICE-ID"),
            lambda x: coded(x, "DataIdentifier", 1, 0x0103, 16, semantic="ID"),
            lambda x: value(x, "Doors", 3, "BV.BCM.STRUCT_Doors")),
    ))
    return s


def phys_const(x, name, pos, phys, dop):
    x.open("PARAM", SEMANTIC="DATA", **{"xsi__type": "PHYS-CONST"})
    x.leaf("SHORT-NAME", name)
    x.leaf("BYTE-POSITION", str(pos))
    x.leaf("PHYS-CONSTANT-VALUE", phys)
    x.leaf("DOP-REF", ID_REF=dop)
    x.close("PARAM")


def table_struct(x, name, pos, key):
    x.open("PARAM", SEMANTIC="DATA", **{"xsi__type": "TABLE-STRUCT"})
    x.leaf("SHORT-NAME", name)
    x.leaf("BYTE-POSITION", str(pos))
    x.leaf("TABLE-KEY-REF", ID_REF=key)
    x.close("PARAM")


def fix_table_keys(text):
    # TABLE-KEY params refer to the table, not to a DOP.
    return text.replace('<DOP-REF ID-REF=""/>', '<TABLE-REF ID-REF="BV.BCM.TAB_Measurements"/>')


def functional_services():
    return [
        Svc("FG.Body.DS_TesterPresent", "TesterPresent", "Tester Present",
            seq(sid(0x3E), lambda x: coded(x, "SubFunction", 1, 0, semantic="SUBFUNCTION")),
            seq(lambda x: coded(x, "SID_PR", 0, 0x7E, semantic="SERVICE-ID"),
                lambda x: coded(x, "SubFunction", 1, 0, semantic="SUBFUNCTION")),
            addressing="FUNCTIONAL-OR-PHYSICAL", semantic="TESTERPRESENT"),
        Svc("FG.Body.DS_ClearAll", "ClearDiagnosticInformation_All", "Clear All Diagnostic Information",
            seq(sid(0x14), lambda x: coded(x, "GroupOfDTC", 1, 0xFFFFFF, 24)),
            seq(lambda x: coded(x, "SID_PR", 0, 0x54, semantic="SERVICE-ID")),
            addressing="FUNCTIONAL", semantic="FAULTCLEAR"),
    ]


def ev_services():
    return [
        did_read("EV.BCM_HW2_SW5.DS_Read_Ambient", "AmbientLightLevel_Read", "Read Ambient Light Level", 0x0200, "BV.BCM.DOP_UINT8", "AmbientLight"),
    ]


def diag_layer_container(version="2.2.0", comparams=True, cp_tag="SIMPLE-VALUE", docref=True):
    x = X()
    x.open("ODX", MODEL_VERSION=version, **{"xmlns__xsi": "http://www.w3.org/2001/XMLSchema-instance"})
    x.open("DIAG-LAYER-CONTAINER", ID="DLC.BCM")
    x.leaf("SHORT-NAME", "DLC_BCM")
    x.leaf("LONG-NAME", "Body Control Module (synthetic)")
    iso5 = "ISO_14229_5_on_ISO_13400_2"
    iso13400 = "ISO_13400_2_DIS_2015"

    def cp(sub, name, val):
        return (f"{sub}.{name}", sub if docref else None, val)

    proto_cp = [cp(iso5, "CP_P2Max", 50000), cp(iso5, "CP_P2Star", 5000000), cp(iso5, "CP_S3Server", 5000000),
                cp(iso13400, "CP_DoIPLogicalTesterAddress", 0x0E80), cp(iso13400, "CP_DoIPLogicalFunctionalAddress", 0xE400)] if comparams else []
    bv_cp = [cp(iso13400, "CP_DoIPLogicalEcuAddress", 0x1A01), cp(iso13400, "CP_DoIPLogicalGatewayAddress", 0x1001)] if comparams else []
    ev_cp = [cp(iso5, "CP_P2Max", 80000)] if comparams else []

    x.open("PROTOCOLS")
    write_layer(x, "PROTOCOL", "PR.UDS_DoIP", "UDS_on_DoIP", "UDS on DoIP", comparams=proto_cp, cp_tag=cp_tag)
    x.close("PROTOCOLS")
    x.open("FUNCTIONAL-GROUPS")
    write_layer(x, "FUNCTIONAL-GROUP", "FG.Body", "FG_Body", "Body domain",
                ddds=lambda x: (x.open("DATA-OBJECT-PROPS"), nrc_dop(x, "FG.Body"), x.close("DATA-OBJECT-PROPS")),
                services=functional_services(), parents=[("PR.UDS_DoIP", "PROTOCOL-REF", ())])
    x.close("FUNCTIONAL-GROUPS")
    x.open("BASE-VARIANTS")
    write_layer(x, "BASE-VARIANT", "BV.BCM", "BCM", "Body Control Module", ddds=bcm_ddds, services=bcm_services(),
                state_charts=bcm_state_charts, comparams=bv_cp, cp_tag=cp_tag, global_neg=True,
                parents=[("FG.Body", "FUNCTIONAL-GROUP-REF", ()), ("PR.UDS_DoIP", "PROTOCOL-REF", ())])
    x.close("BASE-VARIANTS")
    x.open("ECU-VARIANTS")
    write_layer(x, "ECU-VARIANT", "EV.BCM_HW2_SW5", "BCM_HW2_SW5", "BCM hardware 2 software 5",
                ddds=lambda x: (x.open("DATA-OBJECT-PROPS"), nrc_dop(x, "EV.BCM_HW2_SW5"), x.close("DATA-OBJECT-PROPS")),
                services=ev_services(), comparams=ev_cp, cp_tag=cp_tag,
                parents=[("BV.BCM", "BASE-VARIANT-REF", ("DiagnosticSessionControl_Programming", "ClearDiagnosticInformation_All"))])
    x.close("ECU-VARIANTS")
    x.close("DIAG-LAYER-CONTAINER")
    x.close("ODX")
    return fix_table_keys(x.text())


def index_xml(files):
    x = X()
    x.open("CATALOG", F_DTD_VERSION="ODX-2.2.0")
    x.leaf("SHORT-NAME", "BCM_PDX")
    x.open("ABLOCKS")
    x.open("ABLOCK", UPD="UNCHANGED")
    x.leaf("SHORT-NAME", "BCM")
    x.open("FILES")
    for name, mime in files:
        x.leaf("FILE", name, MIME_TYPE=mime, CREATION_DATE="2026-12-06T00:00:00")
    x.close("FILES")
    x.close("ABLOCK")
    x.close("ABLOCKS")
    x.close("CATALOG")
    return x.text()


def write_zip(path, members):
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        for name, data in members:
            info = zipfile.ZipInfo(name, date_time=(2026, 12, 6, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o644 << 16
            z.writestr(info, data)


def broken():
    text = diag_layer_container(comparams=False)
    # A dangling request, DOP, parent and precondition state.
    text = text.replace('<REQUEST-REF ID-REF="RQ.BV.BCM.DS_Read_Serial"/>', '<REQUEST-REF ID-REF="RQ.DoesNotExist"/>')
    text = text.replace('<DOP-REF ID-REF="BV.BCM.DOP_Speed"/>', '<DOP-REF ID-REF="BV.BCM.DOP_Missing"/>')
    text = text.replace('<PARENT-REF ID-REF="BV.BCM" xsi:type="BASE-VARIANT-REF">', '<PARENT-REF ID-REF="BV.Missing" xsi:type="BASE-VARIANT-REF">')
    text = text.replace('<PRE-CONDITION-STATE-REF ID-REF="BV.BCM.S_Level1"/>', '<PRE-CONDITION-STATE-REF ID-REF="BV.BCM.S_Nowhere"/>')
    return text


def main():
    cs = {f"{n}.odx-cs": comparam_subset(n, p) for n, p in COMPARAM_SUBSETS.items()}
    files = [("BCM.odx-d", "application/x-asam.odx.odx-d")] + [(n, "application/x-asam.odx.odx-cs") for n in cs]
    members = [("index.xml", index_xml(files)), ("BCM.odx-d", diag_layer_container())] + list(cs.items())
    write_zip(HERE / "synthetic-bcm.pdx", members)
    (HERE / "synthetic-bcm-201.odx-d").write_text(diag_layer_container("2.0.1", cp_tag="VALUE", docref=False), encoding="utf-8")
    (HERE / "synthetic-nocp.odx-d").write_text(diag_layer_container(comparams=False), encoding="utf-8")
    (HERE / "broken-refs.odx-d").write_text(broken(), encoding="utf-8")


if __name__ == "__main__":
    main()
