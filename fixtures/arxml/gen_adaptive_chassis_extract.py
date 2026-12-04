#!/usr/bin/env python3
"""Writes fixtures/arxml/adaptive-chassis-extract.arxml, the synthetic
tool-shaped adaptive extract the importer tests read. Every name and value is
invented here; edit this script, not the ARXML, then run:

    python3 fixtures/arxml/gen_adaptive_chassis_extract.py
"""
import pathlib
import uuid, sys
NS = uuid.UUID("6f1d2c1e-0000-4000-8000-000000000001")
def U(name): return str(uuid.uuid5(NS, name))
out = []
ind = 0
def w(s=""):
    out.append("  " * ind + s)
class E:
    def __init__(self, tag, attrs=""): self.tag, self.attrs = tag, attrs
    def __enter__(self):
        global ind
        w(f"<{self.tag}{(' ' + self.attrs) if self.attrs else ''}>"); ind += 1
    def __exit__(self, *a):
        global ind
        ind -= 1; w(f"</{self.tag}>")
def t(tag, text, attrs=""):
    w(f"<{tag}{(' ' + attrs) if attrs else ''}>{text}</{tag}>")
def ident(tag, name, path):
    return E(tag, f'UUID="{U(path + "/" + name)}"')
stack = []
def cur(): return "/" + "/".join(stack)
class Pkg:
    def __init__(self, name): self.name = name
    def __enter__(self):
        self.e = E("AR-PACKAGE"); self.e.__enter__(); t("SHORT-NAME", self.name); stack.append(self.name)
    def __exit__(self, *a):
        stack.pop(); self.e.__exit__()
def props(*lines):
    with E("SW-DATA-DEF-PROPS"):
        with E("SW-DATA-DEF-PROPS-VARIANTS"):
            with E("SW-DATA-DEF-PROPS-CONDITIONAL"):
                for l in lines: w(l)
def ref(tag, dest, path): return f'<{tag} DEST="{dest}">{path}</{tag}>'
def desc(text):
    with E("DESC"): t("L-2", text, 'L="EN"')
def longname(text):
    with E("LONG-NAME"): t("L-4", text, 'L="EN"')

BT = "/ara/BaseTypes"; ST = "/ara/StdTypes"
UN = "/Vehicle/Units"; CM = "/Vehicle/CompuMethods"
ADT = "/Vehicle/DataTypes/Application"; IDT = "/Vehicle/DataTypes/Cpp"; LDT = "/Vehicle/DataTypes/Legacy"
SI = "/Vehicle/ServiceInterfaces"; DEP = "/Vehicle/Deployment/SomeIp"; INST = "/Vehicle/Machines/ChassisHpc/Instances"
TP = "/Vehicle/Deployment/Transformation/SomeIpProps"; E2 = "/Vehicle/Safety/E2EProfiles"
CPP = "STD-CPP-IMPLEMENTATION-DATA-TYPE"

w('<?xml version="1.0" encoding="UTF-8" standalone="no"?>')
w("<!--")
w("  Synthetic adaptive-platform system extract for the RadEAU importer tests.")
w("  Authored from the public AUTOSAR AP schema (R20-11); every name, identifier")
w("  and value is invented and no project data went into it. It is shaped like a")
w("  tool export: UUIDs, admin data, descriptions, application data types reached")
w("  through a data type mapping set, C++ implementation types, classic-style")
w("  implementation types, AP SOME/IP transformation props, machine and service")
w("  discovery elements the importer has to step over, a provided and a required")
w("  service instance, and E2E event protection on the instances (profiles 4, 5,")
w("  6 and 7, and one profile RadEAU does not support).")
w("  The expected layout is asserted in crates/radeau-catalog/src/lib.rs.")
w("-->")
w('<AUTOSAR xmlns="http://autosar.org/schema/r4.0" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:schemaLocation="http://autosar.org/schema/r4.0 AUTOSAR_00049.xsd">')
ind = 1
with E("ADMIN-DATA"):
    t("LANGUAGE", "EN")
    with E("USED-LANGUAGES"): t("L-10", "EN", 'L="EN" xml:space="preserve"')
    with E("SDGS"):
        with E("SDG", 'GID="ToolInfo"'):
            t("SD", "Synthetic Extract Writer", 'GID="Tool"'); t("SD", "1.0 &amp; later", 'GID="Version"')
with E("AR-PACKAGES"):
    with Pkg("ara"):
        with E("AR-PACKAGES"):
            with Pkg("BaseTypes"):
                with E("ELEMENTS"):
                    for n, size, enc, native in [("uint8_t",8,"NONE","std::uint8_t"),("uint16_t",16,"NONE","std::uint16_t"),("uint32_t",32,"NONE","std::uint32_t"),("uint64_t",64,"NONE","std::uint64_t"),
                                                 ("int8_t",8,"2C","std::int8_t"),("int16_t",16,"2C","std::int16_t"),("int32_t",32,"2C","std::int32_t"),("int64_t",64,"2C","std::int64_t"),
                                                 ("float",32,"IEEE754","float"),("double",64,"IEEE754","double"),("bool",8,"BOOLEAN","bool")]:
                        with ident("SW-BASE-TYPE", n, cur()):
                            t("SHORT-NAME", n); t("CATEGORY", "FIXED_LENGTH"); t("BASE-TYPE-SIZE", size); t("BASE-TYPE-ENCODING", enc); t("NATIVE-DECLARATION", native)
            with Pkg("StdTypes"):
                with E("ELEMENTS"):
                    for n, b in [("UInt8","uint8_t"),("UInt16","uint16_t"),("UInt32","uint32_t"),("UInt64","uint64_t"),("Int8","int8_t"),("Int16","int16_t"),("Int32","int32_t"),("Int64","int64_t"),("Float","float"),("Double","double"),("Bool","bool")]:
                        with ident(CPP, n, cur()):
                            t("SHORT-NAME", n); t("CATEGORY", "VALUE")
                            props(ref("BASE-TYPE-REF", "SW-BASE-TYPE", f"{BT}/{b}"))
                            t("TYPE-EMITTER", "TYPE_EMITTER_ARA")
                    with ident(CPP, "String", cur()):
                        t("SHORT-NAME", "String"); t("CATEGORY", "STRING"); t("TYPE-EMITTER", "TYPE_EMITTER_ARA")
    with Pkg("Vehicle"):
        longname("Chassis domain, synthetic")
        with E("AR-PACKAGES"):
            with Pkg("Units"):
                with E("ELEMENTS"):
                    with ident("PHYSICAL-DIMENSION", "Velocity", cur()):
                        t("SHORT-NAME", "Velocity"); t("LENGTH-EXP", 1); t("TIME-EXP", -1)
                    for n, d in [("KilometrePerHour","km/h"),("MetrePerSecond","m/s"),("Bar","bar"),("NewtonMetre","Nm"),("Metre","m"),("DegreeCelsius","°C"),("DecibelSquareMetre","dBsm"),("Nanosecond","ns")]:
                        with ident("UNIT", n, cur()):
                            t("SHORT-NAME", n); t("DISPLAY-NAME", d)
                            if n == "KilometrePerHour":
                                t("FACTOR-SI-TO-UNIT", "3.6"); w(ref("PHYSICAL-DIMENSION-REF", "PHYSICAL-DIMENSION", f"{UN}/Velocity"))
            with Pkg("CompuMethods"):
                with E("ELEMENTS"):
                    def linear(name, num0, num1, den, unit=None, cat="LINEAR"):
                        with ident("COMPU-METHOD", name, cur()):
                            t("SHORT-NAME", name); t("CATEGORY", cat)
                            if unit: w(ref("UNIT-REF", "UNIT", f"{UN}/{unit}"))
                            with E("COMPU-INTERNAL-TO-PHYS"):
                                with E("COMPU-SCALES"):
                                    with E("COMPU-SCALE"):
                                        with E("COMPU-RATIONAL-COEFFS"):
                                            with E("COMPU-NUMERATOR"): t("V", num0); t("V", num1)
                                            with E("COMPU-DENOMINATOR"): t("V", den)
                    def table(name, entries, cat="TEXTTABLE", masks=None):
                        with ident("COMPU-METHOD", name, cur()):
                            t("SHORT-NAME", name); t("CATEGORY", cat)
                            with E("COMPU-INTERNAL-TO-PHYS"):
                                with E("COMPU-SCALES"):
                                    for i, (v, label) in enumerate(entries):
                                        with E("COMPU-SCALE"):
                                            t("SHORT-LABEL", label)
                                            if masks: t("MASK", masks[i])
                                            else: t("SYMBOL", label)
                                            t("LOWER-LIMIT", v, 'INTERVAL-TYPE="CLOSED"'); t("UPPER-LIMIT", v, 'INTERVAL-TYPE="CLOSED"')
                                            with E("COMPU-CONST"): t("VT", label)
                    linear("CM_WheelSpeed", 0, 1, 100)                 # 0.01 km/h, unit on the data type
                    linear("CM_BrakePressure", -10, 0.5, 2, "Bar")      # 0.25 bar, offset -5
                    linear("CM_Velocity_cms", 0, 0.01, 1, "MetrePerSecond")
                    linear("CM_Rcs", 0, 0.5, 1, "DecibelSquareMetre")
                    linear("CM_Torque", 0, 0.1, 1, "NewtonMetre")
                    with ident("COMPU-METHOD", "CM_Identical", cur()):
                        t("SHORT-NAME", "CM_Identical"); t("CATEGORY", "IDENTICAL")
                    table("CM_WheelPosition", [(0,"FrontLeft"),(1,"FrontRight"),(2,"RearLeft"),(3,"RearRight")])
                    table("CM_CycleState", [(0,"kInit"),(1,"kMeasuring"),(2,"kBlocked"),(255,"kInvalid")])
                    table("CM_ObjectClass", [(0,"kUnknown"),(1,"kCar"),(2,"kTruck"),(3,"kPedestrian"),(4,"kCyclist")])
                    table("CM_RadarMode", [(0,"kStandby"),(1,"kNearRange"),(2,"kFarRange")])
                    table("CM_Gear", [(-1,"Reverse"),(0,"Neutral"),(1,"First"),(2,"Second")])
                    table("CM_QualityFlags", [(1,"SpeedValid"),(2,"PressureValid"),(4,"AbsActive"),(0x40,"Degraded")], cat="BITFIELD_TEXTTABLE", masks=[1,2,4,"0xC0"])
            with Pkg("DataTypes"):
                with E("AR-PACKAGES"):
                    with Pkg("Application"):
                        with E("ELEMENTS"):
                            def prim(name, cm=None, unit=None, text=None):
                                with ident("APPLICATION-PRIMITIVE-DATA-TYPE", name, cur()):
                                    t("SHORT-NAME", name)
                                    if text: desc(text)
                                    t("CATEGORY", "VALUE")
                                    lines = []
                                    lines.append("<SW-CALIBRATION-ACCESS>READ-ONLY</SW-CALIBRATION-ACCESS>")
                                    if cm: lines.append(ref("COMPU-METHOD-REF", "COMPU-METHOD", f"{CM}/{cm}"))
                                    if unit: lines.append(ref("UNIT-REF", "UNIT", f"{UN}/{unit}"))
                                    props(*lines)
                            prim("WheelSpeed", "CM_WheelSpeed", "KilometrePerHour", "Wheel speed, 0.01 km/h per bit <![CDATA[(range 0 .. 655.35)]]>")
                            prim("BrakePressure", "CM_BrakePressure")
                            prim("WheelPosition", "CM_WheelPosition")
                            prim("Timestamp", None, "Nanosecond")
                            prim("QualityFlags", "CM_QualityFlags")
                            prim("DtcNumber")
                            with ident("APPLICATION-RECORD-DATA-TYPE", "WheelState", cur()):
                                t("SHORT-NAME", "WheelState"); t("CATEGORY", "STRUCTURE")
                                with E("ELEMENTS"):
                                    for en, ty in [("Position","WheelPosition"),("Speed","WheelSpeed"),("Pressure","BrakePressure")]:
                                        with ident("APPLICATION-RECORD-ELEMENT", en, cur()+"/WheelState"):
                                            t("SHORT-NAME", en); w(ref("TYPE-TREF", "APPLICATION-PRIMITIVE-DATA-TYPE", f"{ADT}/{ty}"))
                            with ident("APPLICATION-ARRAY-DATA-TYPE", "WheelStates", cur()):
                                t("SHORT-NAME", "WheelStates"); t("CATEGORY", "ARRAY")
                                with E("ELEMENT"):
                                    t("SHORT-NAME", "Wheel"); w(ref("TYPE-TREF", "APPLICATION-RECORD-DATA-TYPE", f"{ADT}/WheelState"))
                                    t("ARRAY-SIZE-SEMANTICS", "FIXED-SIZE"); t("MAX-NUMBER-OF-ELEMENTS", 4)
                            with ident("APPLICATION-RECORD-DATA-TYPE", "BrakeStatus", cur()):
                                t("SHORT-NAME", "BrakeStatus"); t("CATEGORY", "STRUCTURE")
                                with E("ELEMENTS"):
                                    for en, kind, ty in [("Timestamp","APPLICATION-PRIMITIVE-DATA-TYPE","Timestamp"),("Wheels","APPLICATION-ARRAY-DATA-TYPE","WheelStates"),("Flags","APPLICATION-PRIMITIVE-DATA-TYPE","QualityFlags")]:
                                        with ident("APPLICATION-RECORD-ELEMENT", en, cur()+"/BrakeStatus"):
                                            t("SHORT-NAME", en); w(ref("TYPE-TREF", kind, f"{ADT}/{ty}"))
                            with ident("APPLICATION-ARRAY-DATA-TYPE", "DtcList", cur()):
                                t("SHORT-NAME", "DtcList"); t("CATEGORY", "ARRAY")
                                with E("ELEMENT"):
                                    t("SHORT-NAME", "Dtc"); w(ref("TYPE-TREF", "APPLICATION-PRIMITIVE-DATA-TYPE", f"{ADT}/DtcNumber"))
                                    t("ARRAY-SIZE-SEMANTICS", "VARIABLE-SIZE"); t("MAX-NUMBER-OF-ELEMENTS", 32)
                    with Pkg("Cpp"):
                        with E("ELEMENTS"):
                            def ns():
                                with E("NAMESPACES"):
                                    for s in ["vehicle", "chassis"]:
                                        with E("SYMBOL-PROPS"): t("SHORT-NAME", s); t("SYMBOL", s)
                            def alias(name, target, cm=None, pkg=ST):
                                with ident(CPP, name, cur()):
                                    t("SHORT-NAME", name); t("CATEGORY", "TYPE_REFERENCE"); ns()
                                    if cm: props(ref("COMPU-METHOD-REF", "COMPU-METHOD", f"{CM}/{cm}"))
                                    with E("TYPE-REFERENCE"): w(ref("TYPE-REFERENCE-REF", CPP, f"{pkg}/{target}"))
                                    t("TYPE-EMITTER", "TYPE_EMITTER_ARA")
                            def enum(name, base, cm):
                                with ident(CPP, name, cur()):
                                    t("SHORT-NAME", name); t("CATEGORY", "VALUE"); ns()
                                    props(ref("BASE-TYPE-REF", "SW-BASE-TYPE", f"{BT}/{base}"), ref("COMPU-METHOD-REF", "COMPU-METHOD", f"{CM}/{cm}"))
                                    t("TYPE-EMITTER", "TYPE_EMITTER_ARA")
                            def struct(name, members):
                                with ident(CPP, name, cur()):
                                    t("SHORT-NAME", name); t("CATEGORY", "STRUCTURE"); ns()
                                    with E("SUB-ELEMENTS"):
                                        for en, ty in members:
                                            with ident("CPP-IMPLEMENTATION-DATA-TYPE-ELEMENT", en, cur()+"/"+name):
                                                t("SHORT-NAME", en); t("IS-OPTIONAL", "false")
                                                with E("TYPE-REFERENCE"): w(ref("TYPE-REFERENCE-REF", CPP, ty if ty.startswith("/") else f"{IDT}/{ty}"))
                                    t("TYPE-EMITTER", "TYPE_EMITTER_ARA")
                            def array(name, item, size, cat="ARRAY"):
                                with ident(CPP, name, cur()):
                                    t("SHORT-NAME", name); t("CATEGORY", cat)
                                    if size is not None: t("ARRAY-SIZE", size)
                                    ns()
                                    with E("TEMPLATE-ARGUMENTS"):
                                        with E("CPP-TEMPLATE-ARGUMENT"):
                                            t("CATEGORY", "TEMPLATE_ARGUMENT")
                                            w(ref("TEMPLATE-TYPE-REF", CPP, item if item.startswith("/") else f"{IDT}/{item}"))
                                    t("TYPE-EMITTER", "TYPE_EMITTER_ARA")
                            # implementation side of the application types
                            alias("WheelSpeedImpl", "UInt16"); alias("BrakePressureImpl", "UInt16"); alias("TimestampImpl", "UInt64"); alias("QualityFlagsImpl", "UInt8"); alias("DtcNumberImpl", "UInt32")
                            enum("WheelPositionImpl", "uint8_t", "CM_Identical")
                            struct("WheelStateImpl", [("Position","WheelPositionImpl"),("Speed","WheelSpeedImpl"),("Pressure","BrakePressureImpl")])
                            array("WheelStatesImpl", "WheelStateImpl", 4)
                            struct("BrakeStatusImpl", [("Timestamp","TimestampImpl"),("Wheels","WheelStatesImpl"),("Flags","QualityFlagsImpl")])
                            array("DtcListImpl", "DtcNumberImpl", None, "VECTOR")
                            # radar: C++ types only
                            alias("Velocity", "Int16", "CM_Velocity_cms"); alias("RelativeVelocity", "Velocity", pkg=IDT)
                            alias("Rcs", "Int8", "CM_Rcs"); alias("ObjectId", "UInt16")
                            enum("CycleState", "uint8_t", "CM_CycleState"); enum("ObjectClass", "uint8_t", "CM_ObjectClass"); enum("RadarMode", "uint8_t", "CM_RadarMode")
                            struct("MeasurementHeader", [("SequenceCounter", f"{ST}/UInt32"), ("MeasurementTime", f"{ST}/UInt64"), ("State", "CycleState")])
                            struct("RadarObject", [("Id","ObjectId"),("DistX",f"{ST}/Float"),("DistY",f"{ST}/Float"),("VelX","RelativeVelocity"),("Rcs","Rcs"),("Class","ObjectClass"),("Exists",f"{ST}/Bool")])
                            array("RadarObjects", "RadarObject", 3)
                            struct("RadarObjectList", [("Header","MeasurementHeader"),("NumObjects",f"{ST}/UInt8"),("Objects","RadarObjects")])
                            array("SerialNumber", f"{ST}/UInt8", 6); array("RawSpectrum", f"{ST}/UInt8", 128)
                            struct("Calibration", [("MountingYaw",f"{ST}/Double"),("OffsetX",f"{ST}/Int32"),("UptimeNs",f"{ST}/Int64"),("Serial","SerialNumber"),("Spectrum","RawSpectrum"),("Checksum",f"{ST}/UInt16")])
                            array("RadarDetections", "RadarObject", None, "VECTOR")
                    with Pkg("Legacy"):
                        with E("ELEMENTS"):
                            def impl_value(name, base):
                                with ident("IMPLEMENTATION-DATA-TYPE", name, cur()):
                                    t("SHORT-NAME", name); t("CATEGORY", "VALUE")
                                    props(ref("BASE-TYPE-REF", "SW-BASE-TYPE", f"{BT}/{base}"))
                            impl_value("sint16", "int16_t"); impl_value("sint8", "int8_t"); impl_value("uint8", "uint8_t")
                            with ident("IMPLEMENTATION-DATA-TYPE", "Torque_t", cur()):
                                t("SHORT-NAME", "Torque_t"); t("CATEGORY", "TYPE_REFERENCE")
                                props(ref("COMPU-METHOD-REF", "COMPU-METHOD", f"{CM}/CM_Torque"), ref("IMPLEMENTATION-DATA-TYPE-REF", "IMPLEMENTATION-DATA-TYPE", f"{LDT}/sint16"))
                            with ident("IMPLEMENTATION-DATA-TYPE", "Gear_t", cur()):
                                t("SHORT-NAME", "Gear_t"); t("CATEGORY", "TYPE_REFERENCE")
                                props(ref("COMPU-METHOD-REF", "COMPU-METHOD", f"{CM}/CM_Gear"), ref("IMPLEMENTATION-DATA-TYPE-REF", "IMPLEMENTATION-DATA-TYPE", f"{LDT}/sint8"))
                            with ident("IMPLEMENTATION-DATA-TYPE", "TorqueStatus_t", cur()):
                                t("SHORT-NAME", "TorqueStatus_t"); t("CATEGORY", "STRUCTURE")
                                with E("SUB-ELEMENTS"):
                                    for en, ty in [("Actual","Torque_t"),("Requested","Torque_t"),("Gear","Gear_t")]:
                                        with ident("IMPLEMENTATION-DATA-TYPE-ELEMENT", en, cur()+"/TorqueStatus_t"):
                                            t("SHORT-NAME", en); t("CATEGORY", "TYPE_REFERENCE")
                                            props(ref("IMPLEMENTATION-DATA-TYPE-REF", "IMPLEMENTATION-DATA-TYPE", f"{LDT}/{ty}"))
                                    with ident("IMPLEMENTATION-DATA-TYPE-ELEMENT", "CylinderTemps", cur()+"/TorqueStatus_t"):
                                        t("SHORT-NAME", "CylinderTemps"); t("CATEGORY", "ARRAY")
                                        with E("SUB-ELEMENTS"):
                                            with E("IMPLEMENTATION-DATA-TYPE-ELEMENT"):
                                                t("SHORT-NAME", "CylinderTempsElement"); t("CATEGORY", "TYPE_REFERENCE"); t("ARRAY-SIZE", 4); t("ARRAY-SIZE-SEMANTICS", "FIXED-SIZE")
                                                props(ref("IMPLEMENTATION-DATA-TYPE-REF", "IMPLEMENTATION-DATA-TYPE", f"{LDT}/uint8"))
                    with Pkg("Mappings"):
                        with E("ELEMENTS"):
                            with ident("DATA-TYPE-MAPPING-SET", "ChassisTypeMappings", cur()):
                                t("SHORT-NAME", "ChassisTypeMappings")
                                with E("DATA-TYPE-MAPS"):
                                    for a, kind in [("WheelSpeed","PRIMITIVE"),("BrakePressure","PRIMITIVE"),("WheelPosition","PRIMITIVE"),("Timestamp","PRIMITIVE"),("QualityFlags","PRIMITIVE"),("DtcNumber","PRIMITIVE"),("WheelState","RECORD"),("WheelStates","ARRAY"),("BrakeStatus","RECORD"),("DtcList","ARRAY")]:
                                        with E("DATA-TYPE-MAP"):
                                            w(ref("APPLICATION-DATA-TYPE-REF", f"APPLICATION-{kind}-DATA-TYPE", f"{ADT}/{a}"))
                                            w(ref("IMPLEMENTATION-DATA-TYPE-REF", CPP, f"{IDT}/{a}Impl"))
            with Pkg("ServiceInterfaces"):
                with E("ELEMENTS"):
                    def iface(name, events, fields, methods, major, minor):
                        with ident("SERVICE-INTERFACE", name, cur()):
                            t("SHORT-NAME", name)
                            with E("NAMESPACES"):
                                for s in ["vehicle", "chassis"]:
                                    with E("SYMBOL-PROPS"): t("SHORT-NAME", s); t("SYMBOL", s)
                            if events:
                                with E("EVENTS"):
                                    for en, dest, ty in events:
                                        with ident("VARIABLE-DATA-PROTOTYPE", en, cur()+"/"+name):
                                            t("SHORT-NAME", en); w(ref("TYPE-TREF", dest, ty))
                            if fields:
                                with E("FIELDS"):
                                    for fn, dest, ty, g, n, s in fields:
                                        with ident("FIELD", fn, cur()+"/"+name):
                                            t("SHORT-NAME", fn); w(ref("TYPE-TREF", dest, ty)); t("HAS-GETTER", g); t("HAS-NOTIFIER", n); t("HAS-SETTER", s)
                            t("MAJOR-VERSION", major)
                            if methods:
                                with E("METHODS"):
                                    for mn in methods:
                                        with ident("CLIENT-SERVER-OPERATION", mn, cur()+"/"+name):
                                            t("SHORT-NAME", mn)
                                            with E("ARGUMENTS"):
                                                with E("ARGUMENT-DATA-PROTOTYPE"):
                                                    t("SHORT-NAME", "result"); w(ref("TYPE-TREF", CPP, f"{ST}/Bool")); t("DIRECTION", "OUT")
                            t("MINOR-VERSION", minor)
                    iface("BrakeControl", [("BrakeStatus","APPLICATION-RECORD-DATA-TYPE",f"{ADT}/BrakeStatus"),("ActiveDtcs","APPLICATION-ARRAY-DATA-TYPE",f"{ADT}/DtcList")], [], ["ReleaseParkBrake"], 2, 0)
                    iface("RadarFront", [("ObjectList",CPP,f"{IDT}/RadarObjectList"),("Calibration",CPP,f"{IDT}/Calibration"),("Detections",CPP,f"{IDT}/RadarDetections")],
                          [("Mode",CPP,f"{IDT}/RadarMode","true","true","true"),("SensorName",CPP,f"{ST}/String","true","false","false")], ["TriggerCalibration"], 1, 4)
                    iface("PowertrainStatus", [("Torque","IMPLEMENTATION-DATA-TYPE",f"{LDT}/TorqueStatus_t"),("LegacyTorque","IMPLEMENTATION-DATA-TYPE",f"{LDT}/TorqueStatus_t")], [], [], 1, 0)
            with Pkg("Deployment"):
                with E("AR-PACKAGES"):
                    with Pkg("SomeIp"):
                        with E("ELEMENTS"):
                            def deployment(name, iface_name, sid, major, minor, events, fields, methods):
                                p = cur() + "/" + name
                                with ident("SOMEIP-SERVICE-INTERFACE-DEPLOYMENT", name, cur()):
                                    t("SHORT-NAME", name)
                                    with E("EVENT-DEPLOYMENTS"):
                                        for en, eid, proto in events:
                                            with ident("SOMEIP-EVENT-DEPLOYMENT", en, p):
                                                t("SHORT-NAME", f"{en}_Event"); w(ref("EVENT-REF", "VARIABLE-DATA-PROTOTYPE", f"{SI}/{iface_name}/{en}"))
                                                t("EVENT-ID", eid); t("TRANSPORT-PROTOCOL", proto)
                                    if fields:
                                        with E("FIELD-DEPLOYMENTS"):
                                            for fn, get, notifier, setm in fields:
                                                with ident("SOMEIP-FIELD-DEPLOYMENT", fn, p):
                                                    t("SHORT-NAME", f"{fn}_Field"); w(ref("FIELD-REF", "FIELD", f"{SI}/{iface_name}/{fn}"))
                                                    if get is not None:
                                                        with E("GET"): t("SHORT-NAME", f"{fn}_Get"); t("METHOD-ID", get); t("TRANSPORT-PROTOCOL", "TCP")
                                                    if notifier is not None:
                                                        with E("NOTIFIER"): t("SHORT-NAME", f"{fn}_Notifier"); t("EVENT-ID", notifier); t("TRANSPORT-PROTOCOL", "UDP")
                                                    if setm is not None:
                                                        with E("SET"): t("SHORT-NAME", f"{fn}_Set"); t("METHOD-ID", setm); t("TRANSPORT-PROTOCOL", "TCP")
                                    if methods:
                                        with E("METHOD-DEPLOYMENTS"):
                                            for mn, mid in methods:
                                                with ident("SOMEIP-METHOD-DEPLOYMENT", mn, p):
                                                    t("SHORT-NAME", f"{mn}_Method"); w(ref("METHOD-REF", "CLIENT-SERVER-OPERATION", f"{SI}/{iface_name}/{mn}")); t("METHOD-ID", mid); t("TRANSPORT-PROTOCOL", "TCP")
                                    w(ref("SERVICE-INTERFACE-REF", "SERVICE-INTERFACE", f"{SI}/{iface_name}"))
                                    with E("EVENT-GROUPS"):
                                        with ident("SOMEIP-EVENT-GROUP", "All", p):
                                            t("SHORT-NAME", "AllEvents"); t("EVENT-GROUP-ID", 1)
                                            with E("EVENT-REFS"):
                                                for en, _, _ in events: w(ref("EVENT-REF", "SOMEIP-EVENT-DEPLOYMENT", f"{p}/{en}_Event"))
                                                for fn, _, notifier, _ in fields:
                                                    if notifier is not None: w(ref("EVENT-REF", "SOMEIP-EVENT-DEPLOYMENT", f"{p}/{fn}_Field/{fn}_Notifier"))
                                    t("SERVICE-INTERFACE-ID", sid)
                                    with E("SERVICE-INTERFACE-VERSION"): t("MAJOR-VERSION", major); t("MINOR-VERSION", minor)
                            deployment("BrakeControl_SomeIp", "BrakeControl", 19713, 2, 0, [("BrakeStatus", 1, "UDP"), ("ActiveDtcs", 2, "TCP")], [], [("ReleaseParkBrake", 1)])
                            deployment("RadarFront_SomeIp", "RadarFront", "0x4D10", 1, 4, [("ObjectList", 32769, "UDP"), ("Calibration", 32770, "TCP"), ("Detections", 32771, "TCP")],
                                       [("Mode", 16, 32784, 17), ("SensorName", 18, None, None)], [("TriggerCalibration", 1)])
                            deployment("PowertrainStatus_SomeIp", "PowertrainStatus", 19744, 1, 0, [("Torque", 1, "UDP"), ("LegacyTorque", 2, "UDP")], [], [])
                    with Pkg("Transformation"):
                        with E("ELEMENTS"):
                            with ident("TRANSFORMATION-PROPS-SET", "SomeIpProps", cur()):
                                t("SHORT-NAME", "SomeIpProps")
                                with E("TRANSFORMATION-PROPSS"):
                                    for n, order, sl in [("LittleEndian","MOST-SIGNIFICANT-BYTE-LAST",0),("BigEndianStructLength16","MOST-SIGNIFICANT-BYTE-FIRST",2)]:
                                        with ident("AP-SOMEIP-TRANSFORMATION-PROPS", n, cur()+"/SomeIpProps"):
                                            t("SHORT-NAME", n); t("ALIGNMENT", 8); t("BYTE-ORDER", order)
                                            t("SIZE-OF-ARRAY-LENGTH-FIELD", 4); t("SIZE-OF-STRING-LENGTH-FIELD", 4); t("SIZE-OF-STRUCT-LENGTH-FIELD", sl); t("SIZE-OF-UNION-LENGTH-FIELD", 4)
                                            t("IS-DYNAMIC-LENGTH-FIELD-SIZE", "false"); t("STRING-ENCODING", "UTF-8")
                            with ident("TRANSFORMATION-PROPS-TO-SERVICE-INTERFACE-ELEMENT-MAPPING-SET", "PropsMappings", cur()):
                                t("SHORT-NAME", "PropsMappings")
                                with E("MAPPINGS"):
                                    with ident("TRANSFORMATION-PROPS-TO-SERVICE-INTERFACE-ELEMENT-MAPPING", "Radar", cur()):
                                        t("SHORT-NAME", "RadarLittleEndian")
                                        with E("EVENT-REFS"):
                                            for en in ["ObjectList", "Calibration", "Detections"]: w(ref("EVENT-REF", "VARIABLE-DATA-PROTOTYPE", f"{SI}/RadarFront/{en}"))
                                        with E("FIELD-REFS"):
                                            w(ref("FIELD-REF", "FIELD", f"{SI}/RadarFront/Mode")); w(ref("FIELD-REF", "FIELD", f"{SI}/RadarFront/SensorName"))
                                        w(ref("TRANSFORMATION-PROPS-REF", "AP-SOMEIP-TRANSFORMATION-PROPS", f"{TP}/LittleEndian"))
                                    with ident("TRANSFORMATION-PROPS-TO-SERVICE-INTERFACE-ELEMENT-MAPPING", "Powertrain", cur()):
                                        t("SHORT-NAME", "PowertrainStructLength")
                                        with E("EVENT-REFS"):
                                            for en in ["Torque", "LegacyTorque"]: w(ref("EVENT-REF", "VARIABLE-DATA-PROTOTYPE", f"{SI}/PowertrainStatus/{en}"))
                                        w(ref("TRANSFORMATION-PROPS-REF", "AP-SOMEIP-TRANSFORMATION-PROPS", f"{TP}/BigEndianStructLength16"))
            with Pkg("Safety"):
                with E("ELEMENTS"):
                    with ident("E-2-E-PROFILE-CONFIGURATION-SET", "E2EProfiles", cur()):
                        t("SHORT-NAME", "E2EProfiles")
                        with E("E-2-E-PROFILE-CONFIGURATIONS"):
                            for n, prof in [("Profile4","PROFILE_04"),("Profile5","PROFILE_05"),("Profile6","PROFILE_06"),("Profile7","PROFILE_07"),("Profile11","PROFILE_11")]:
                                with ident("E-2-E-PROFILE-CONFIGURATION", n, cur()):
                                    t("SHORT-NAME", n); t("DATA-ID-MODE", "ALL-16-BIT"); t("MAX-DELTA-COUNTER", 2); t("MAX-ERROR-STATE-INIT", 1); t("MAX-ERROR-STATE-INVALID", 1); t("MAX-ERROR-STATE-VALID", 2)
                                    t("MIN-OK-STATE-INIT", 1); t("MIN-OK-STATE-INVALID", 2); t("MIN-OK-STATE-VALID", 1); t("PROFILE-NAME", prof); t("WINDOW-SIZE-VALID", 5)
            with Pkg("Machines"):
                with E("AR-PACKAGES"):
                    with Pkg("ChassisHpc"):
                        with E("ELEMENTS"):
                            with ident("MACHINE-DESIGN", "ChassisHpc", cur()):
                                t("SHORT-NAME", "ChassisHpcDesign")
                                with E("COMMUNICATION-CONNECTORS"):
                                    with E("ETHERNET-COMMUNICATION-CONNECTOR"):
                                        t("SHORT-NAME", "Eth0")
                                        with E("UNICAST-NETWORK-ENDPOINT-REFS"): w(ref("UNICAST-NETWORK-ENDPOINT-REF", "NETWORK-ENDPOINT", "/Vehicle/Machines/Network/Backbone/Vlan10/ChassisHpcEndpoint"))
                                with E("SERVICE-DISCOVER-CONFIGS"):
                                    with E("SOMEIP-SERVICE-DISCOVERY"):
                                        w(ref("MULTICAST-SD-IP-ADDRESS-REF", "NETWORK-ENDPOINT", "/Vehicle/Machines/Network/Backbone/Vlan10/SdMulticast")); t("SOMEIP-SERVICE-DISCOVERY-PORT", 30490)
                            with ident("SOMEIP-SD-SERVER-SERVICE-INSTANCE-CONFIG", "SdServer", cur()):
                                t("SHORT-NAME", "SdServerDefault")
                                with E("INITIAL-OFFER-BEHAVIOR"): t("INITIAL-DELAY-MAX-VALUE", "0.1"); t("INITIAL-DELAY-MIN-VALUE", "0.01"); t("INITIAL-REPETITIONS-BASE-DELAY", "0.2"); t("INITIAL-REPETITIONS-MAX", 3)
                                t("OFFER-CYCLIC-DELAY", "1.0"); t("SERVICE-OFFER-TIME-TO-LIVE", 3)
                    with Pkg("Network"):
                        with E("ELEMENTS"):
                            with ident("ETHERNET-CLUSTER", "Backbone", cur()):
                                t("SHORT-NAME", "Backbone")
                                with E("ETHERNET-CLUSTER-VARIANTS"):
                                    with E("ETHERNET-CLUSTER-CONDITIONAL"):
                                        with E("PHYSICAL-CHANNELS"):
                                            with E("ETHERNET-PHYSICAL-CHANNEL"):
                                                t("SHORT-NAME", "Vlan10")
                                                with E("NETWORK-ENDPOINTS"):
                                                    for n, ip in [("ChassisHpcEndpoint","10.10.0.20"),("SdMulticast","239.192.255.251")]:
                                                        with E("NETWORK-ENDPOINT"):
                                                            t("SHORT-NAME", n)
                                                            with E("NETWORK-ENDPOINT-ADDRESSES"):
                                                                with E("IPV-4-CONFIGURATION"): t("IPV-4-ADDRESS", ip); t("NETWORK-MASK", "255.255.0.0")
                                                with E("VLAN"): t("SHORT-NAME", "Vlan10"); t("VLAN-IDENTIFIER", 10)
                    with Pkg("Instances"):
                        with E("ELEMENTS"):
                            IP = cur()
                            def protection(event_path, profile, data_id, length=None, name=None, maxlen=None):
                                with E("END-2-END-EVENT-PROTECTION-PROPS"):
                                    if name: t("SHORT-NAME", name)
                                    with E("DATA-IDS"): t("DATA-ID", data_id)
                                    if length is not None: t("DATA-LENGTH", length)
                                    t("DATA-UPDATE-PERIOD", "0.02")
                                    w(ref("E-2-E-PROFILE-CONFIGURATION-REF", "E-2-E-PROFILE-CONFIGURATION", f"/Vehicle/Safety/E2EProfiles/{profile}"))
                                    w(ref("EVENT-REF", "SOMEIP-EVENT-DEPLOYMENT", event_path))
                                    if maxlen is not None: t("MAX-DATA-LENGTH", maxlen); t("MIN-DATA-LENGTH", 0)
                            def instance(tag, name, dep, iid, protections):
                                with ident(tag, name, cur()):
                                    t("SHORT-NAME", name)
                                    w(ref("SERVICE-INTERFACE-DEPLOYMENT-REF", "SOMEIP-SERVICE-INTERFACE-DEPLOYMENT", f"{DEP}/{dep}"))
                                    with E("E-2-E-EVENT-PROTECTION-PROPSS"):
                                        for p in protections: protection(*p[0], **p[1])
                                    if tag.startswith("PROVIDED"):
                                        with E("PROVIDED-EVENT-GROUPS"):
                                            with E("SOMEIP-PROVIDED-EVENT-GROUP"):
                                                t("SHORT-NAME", "AllEvents"); w(ref("EVENT-GROUP-REF", "SOMEIP-EVENT-GROUP", f"{DEP}/{dep}/AllEvents")); t("MULTICAST-THRESHOLD", 2)
                                        w(ref("SD-SERVER-CONFIG-REF", "SOMEIP-SD-SERVER-SERVICE-INSTANCE-CONFIG", "/Vehicle/Machines/ChassisHpc/SdServerDefault"))
                                        t("SERVICE-INSTANCE-ID", iid)
                                    else:
                                        t("REQUIRED-MINOR-VERSION", "ANY"); t("REQUIRED-SERVICE-INSTANCE-ID", iid)
                            instance("PROVIDED-SOMEIP-SERVICE-INSTANCE", "BrakeControl_Provided", "BrakeControl_SomeIp", 1,
                                     [((f"{DEP}/BrakeControl_SomeIp/BrakeStatus_Event", "Profile7", 10597059), dict(maxlen=32768))])
                            instance("PROVIDED-SOMEIP-SERVICE-INSTANCE", "RadarFront_Provided", "RadarFront_SomeIp", "0x0002",
                                     [((f"{DEP}/RadarFront_SomeIp/ObjectList_Event", "Profile4", "0x0A0B0C0D"), dict(length=568)),
                                      ((f"{DEP}/RadarFront_SomeIp/Mode_Field/Mode_Notifier", "Profile6", "0x1D2E"), dict(length=48, name="ModeNotifierProtection"))])
                            instance("REQUIRED-SOMEIP-SERVICE-INSTANCE", "PowertrainStatus_Required", "PowertrainStatus_SomeIp", 5,
                                     [((f"{DEP}/PowertrainStatus_SomeIp/Torque_Event", "Profile5", 17493), dict(length=112)),
                                      ((f"{DEP}/PowertrainStatus_SomeIp/LegacyTorque_Event", "Profile11", 291), {})])
                            with ident("SOMEIP-SERVICE-INSTANCE-TO-MACHINE-MAPPING", "Map", cur()):
                                t("SHORT-NAME", "ChassisHpcSomeIpMapping")
                                w(ref("COMMUNICATION-CONNECTOR-REF", "ETHERNET-COMMUNICATION-CONNECTOR", "/Vehicle/Machines/ChassisHpc/ChassisHpcDesign/Eth0"))
                                with E("SERVICE-INSTANCE-REFS"):
                                    w(ref("SERVICE-INSTANCE-REF", "PROVIDED-SOMEIP-SERVICE-INSTANCE", f"{IP}/BrakeControl_Provided"))
                                    w(ref("SERVICE-INSTANCE-REF", "PROVIDED-SOMEIP-SERVICE-INSTANCE", f"{IP}/RadarFront_Provided"))
                                    w(ref("SERVICE-INSTANCE-REF", "REQUIRED-SOMEIP-SERVICE-INSTANCE", f"{IP}/PowertrainStatus_Required"))
                                t("EVENT-MULTICAST-UDP-PORT", 30502); t("TCP-PORT", 30501); t("UDP-PORT", 30501)
ind = 0
w("</AUTOSAR>")
target = sys.argv[1] if len(sys.argv) > 1 else pathlib.Path(__file__).with_name("adaptive-chassis-extract.arxml")
open(target, "w", encoding="utf-8").write("\n".join(out) + "\n")
