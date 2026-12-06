#!/usr/bin/env python3
"""Writes the synthetic AUTOSAR Diagnostic Extract fixtures the radeau-diagdb
tests read (PLAN v0.1.34, DG-043..045). Every name, address and value is
invented here and shaped like a classic DaVinci / tool-exported DEXT
(AUTOSAR_00049 schema). Edit this script, not the ARXML, then run:

    python3 fixtures/dext/gen_synthetic_dext.py

Outputs (next to this script):
  synthetic-dext.arxml          service table with session control, ECU
                                reset, security access, read/write DID,
                                routine control, IO control, read/clear DTC,
                                communication control, control DTC setting,
                                request download; DIDs with data elements,
                                routines, sessions with P2/P2*, security
                                levels, access permissions, a diagnostic
                                connection resolved through DoIP TP config.
  synthetic-dext-minimal.arxml  the same services without ECU address, DoIP
                                config or session timings: those come out null.
  broken-refs-dext.arxml        dangling DID, access permission, session and
                                connection references.
"""
import pathlib
import uuid

HERE = pathlib.Path(__file__).resolve().parent
NS = uuid.UUID("6f1d2c1e-0000-4000-8000-0000000000de")


class W:
    def __init__(self):
        self.out = ['<?xml version="1.0" encoding="UTF-8"?>']
        self.ind = 0
        self.stack = []

    def w(self, s):
        self.out.append("  " * self.ind + s)

    def open(self, tag, attrs=""):
        self.w(f"<{tag}{(' ' + attrs) if attrs else ''}>")
        self.ind += 1

    def close(self, tag):
        self.ind -= 1
        self.w(f"</{tag}>")

    def leaf(self, tag, text, attrs=""):
        self.w(f"<{tag}{(' ' + attrs) if attrs else ''}>{text}</{tag}>")

    def named(self, tag, name, path):
        self.open(tag, f'UUID="{uuid.uuid5(NS, path + "/" + name)}"')
        self.leaf("SHORT-NAME", name)

    def text(self):
        return "\n".join(self.out) + "\n"


DX = "/BCM/DiagnosticExtract"
BT = "/BCM/BaseTypes"
CM = "/BCM/CompuMethods"
UN = "/BCM/Units"


def ref(tag, dest, path):
    return f'<{tag} DEST="{dest}">{path}</{tag}>'


def build(minimal=False, broken=False):
    x = W()
    x.open("AUTOSAR", 'xmlns="http://autosar.org/schema/r4.0" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" '
           'xsi:schemaLocation="http://autosar.org/schema/r4.0 AUTOSAR_00049.xsd"')
    x.open("AR-PACKAGES")
    x.named("AR-PACKAGE", "BCM", "")
    x.open("AR-PACKAGES")

    # ---- base types, compu methods, units
    x.named("AR-PACKAGE", "BaseTypes", "/BCM")
    x.open("ELEMENTS")
    for name, size, enc in (("uint8", 8, "NONE"), ("uint16", 16, "NONE"), ("uint32", 32, "NONE"), ("sint8", 8, "2C")):
        x.named("SW-BASE-TYPE", name, BT)
        x.leaf("CATEGORY", "FIXED_LENGTH")
        x.leaf("BASE-TYPE-SIZE", str(size))
        x.leaf("BASE-TYPE-ENCODING", enc)
        x.close("SW-BASE-TYPE")
    x.close("ELEMENTS")
    x.close("AR-PACKAGE")

    x.named("AR-PACKAGE", "Units", "/BCM")
    x.open("ELEMENTS")
    for name, disp in (("kmh", "km/h"), ("Volt", "V"), ("degC", "degC")):
        x.named("UNIT", name, UN)
        x.leaf("DISPLAY-NAME", disp)
        x.close("UNIT")
    x.close("ELEMENTS")
    x.close("AR-PACKAGE")

    x.named("AR-PACKAGE", "CompuMethods", "/BCM")
    x.open("ELEMENTS")

    def linear(name, factor, offset, unit):
        x.named("COMPU-METHOD", name, CM)
        x.leaf("CATEGORY", "LINEAR")
        x.w(ref("UNIT-REF", "UNIT", f"{UN}/{unit}"))
        x.open("COMPU-INTERNAL-TO-PHYS")
        x.open("COMPU-SCALES")
        x.open("COMPU-SCALE")
        x.open("COMPU-RATIONAL-COEFFS")
        x.open("COMPU-NUMERATOR")
        x.leaf("V", str(offset))
        x.leaf("V", str(factor))
        x.close("COMPU-NUMERATOR")
        x.open("COMPU-DENOMINATOR")
        x.leaf("V", "1")
        x.close("COMPU-DENOMINATOR")
        x.close("COMPU-RATIONAL-COEFFS")
        x.close("COMPU-SCALE")
        x.close("COMPU-SCALES")
        x.close("COMPU-INTERNAL-TO-PHYS")
        x.close("COMPU-METHOD")

    linear("CM_Speed", "0.01", 0, "kmh")
    linear("CM_Voltage", "0.1", 0, "Volt")
    linear("CM_Temp", "1", -40, "degC")
    x.named("COMPU-METHOD", "CM_DoorState", CM)
    x.leaf("CATEGORY", "TEXTTABLE")
    x.open("COMPU-INTERNAL-TO-PHYS")
    x.open("COMPU-SCALES")
    for v, t in ((0, "Closed"), (1, "Ajar"), (2, "Open")):
        x.open("COMPU-SCALE")
        x.leaf("LOWER-LIMIT", str(v))
        x.leaf("UPPER-LIMIT", str(v))
        x.open("COMPU-CONST")
        x.leaf("VT", t)
        x.close("COMPU-CONST")
        x.close("COMPU-SCALE")
    x.close("COMPU-SCALES")
    x.close("COMPU-INTERNAL-TO-PHYS")
    x.close("COMPU-METHOD")
    x.close("ELEMENTS")
    x.close("AR-PACKAGE")

    # ---- ECU instance, PDUs, DoIP TP config
    x.named("AR-PACKAGE", "System", "/BCM")
    x.open("ELEMENTS")
    x.named("ECU-INSTANCE", "BCM", "/BCM/System")
    if not minimal:
        x.leaf("DIAGNOSTIC-ADDRESS", "6657")  # 0x1A01
    x.close("ECU-INSTANCE")
    for p in ("BCM_DiagReqPhys", "BCM_DiagReqFunc", "BCM_DiagResp"):
        x.named("DCM-I-PDU", p, "/BCM/System")
        x.leaf("LENGTH", "4095")
        x.leaf("DIAG-PDU-TYPE", "DIAG-REQUEST" if "Req" in p else "DIAG-RESPONSE")
        x.close("DCM-I-PDU")
    if not minimal:
        x.named("DO-IP-TP-CONFIG", "DoIpTpConfig", "/BCM/System")
        x.open("DO-IP-LOGIC-ADDRESSS")
        for n, a in (("Tester", 0x0E80), ("BCM", 0x1A01), ("Functional", 0xE400)):
            x.named("DO-IP-LOGIC-ADDRESS", n, "/BCM/System/DoIpTpConfig")
            x.leaf("ADDRESS", str(a))
            x.close("DO-IP-LOGIC-ADDRESS")
        x.close("DO-IP-LOGIC-ADDRESSS")
        x.open("TP-CONNECTIONS")
        for ident, src, dst, pdu in (("Conn_Phys", "Tester", "BCM", "BCM_DiagReqPhys"),
                                     ("Conn_Func", "Tester", "Functional", "BCM_DiagReqFunc"),
                                     ("Conn_Resp", "BCM", "Tester", "BCM_DiagResp")):
            x.open("DO-IP-TP-CONNECTION")
            x.named("IDENT", ident, "/BCM/System/DoIpTpConfig")
            x.close("IDENT")
            x.w(ref("DO-IP-SOURCE-ADDRESS-REF", "DO-IP-LOGIC-ADDRESS", f"/BCM/System/DoIpTpConfig/{src}"))
            x.w(ref("DO-IP-TARGET-ADDRESS-REF", "DO-IP-LOGIC-ADDRESS", f"/BCM/System/DoIpTpConfig/{dst}"))
            x.w(ref("TP-SDU-REF", "DCM-I-PDU", f"/BCM/System/{pdu}"))
            x.close("DO-IP-TP-CONNECTION")
        x.close("TP-CONNECTIONS")
        x.close("DO-IP-TP-CONFIG")
    x.close("ELEMENTS")
    x.close("AR-PACKAGE")

    # ---- the diagnostic extract
    x.named("AR-PACKAGE", "DiagnosticExtract", "/BCM")
    x.open("ELEMENTS")

    sessions = (("Default", 1, "0.05", "5.0"), ("Programming", 2, "0.05", "5.0"), ("Extended", 3, "0.05", "5.0"))
    for name, sid, p2, p2s in sessions:
        x.named("DIAGNOSTIC-SESSION", name, DX)
        x.leaf("ID", str(sid))
        x.leaf("JUMP-TO-BOOT-LOADER", "PROGRAMMING-BOOT" if name == "Programming" else "NO-BOOT")
        if not minimal:
            x.leaf("P-2-SERVER-MAX", p2)
            x.leaf("P-2-STAR-SERVER-MAX", p2s)
        x.close("DIAGNOSTIC-SESSION")
    for name, seed in (("Level1", 1), ("Level3", 5)):
        x.named("DIAGNOSTIC-SECURITY-LEVEL", name, DX)
        x.leaf("KEY-SIZE", "4")
        x.leaf("NUM-FAILED-SECURITY-ACCESS", "3")
        x.leaf("SECURITY-DELAY-TIME", "10.0")
        x.leaf("SEED-SIZE", "4")
        x.close("DIAGNOSTIC-SECURITY-LEVEL")

    def permission(name, sess, levels):
        x.named("DIAGNOSTIC-ACCESS-PERMISSION", name, DX)
        x.open("DIAGNOSTIC-SESSION-REFS")
        for s in sess:
            x.w(ref("DIAGNOSTIC-SESSION-REF", "DIAGNOSTIC-SESSION", f"{DX}/{s}"))
        x.close("DIAGNOSTIC-SESSION-REFS")
        if levels:
            x.open("SECURITY-LEVEL-REFS")
            for l in levels:
                x.w(ref("SECURITY-LEVEL-REF", "DIAGNOSTIC-SECURITY-LEVEL", f"{DX}/{l}"))
            x.close("SECURITY-LEVEL-REFS")
        x.close("DIAGNOSTIC-ACCESS-PERMISSION")

    permission("AP_AllSessions", ["Default", "Programming", "Extended"], [])
    permission("AP_Extended", ["Extended"] if not broken else ["Nowhere"], [])
    permission("AP_Extended_L1", ["Extended"], ["Level1"])
    permission("AP_Programming_L3", ["Programming"], ["Level3"])

    def data_element(name, base, compu=None, count=None, var=False):
        x.open("DIAGNOSTIC-PARAMETER")
        x.leaf("BIT-OFFSET", str(data_element.offset))
        x.open("DATA-ELEMENTS")
        x.named("DIAGNOSTIC-DATA-ELEMENT", name, DX + "/elements")
        if count:
            x.leaf("ARRAY-SIZE-SEMANTICS", "VARIABLE-SIZE" if var else "FIXED-SIZE")
            x.leaf("MAX-NUMBER-OF-ELEMENTS", str(count))
        x.open("SW-DATA-DEF-PROPS")
        x.open("SW-DATA-DEF-PROPS-VARIANTS")
        x.open("SW-DATA-DEF-PROPS-CONDITIONAL")
        x.w(ref("BASE-TYPE-REF", "SW-BASE-TYPE", f"{BT}/{base}"))
        if compu:
            x.w(ref("COMPU-METHOD-REF", "COMPU-METHOD", f"{CM}/{compu}"))
        x.close("SW-DATA-DEF-PROPS-CONDITIONAL")
        x.close("SW-DATA-DEF-PROPS-VARIANTS")
        x.close("SW-DATA-DEF-PROPS")
        x.close("DIAGNOSTIC-DATA-ELEMENT")
        x.close("DATA-ELEMENTS")
        x.close("DIAGNOSTIC-PARAMETER")
        size = {"uint8": 8, "uint16": 16, "uint32": 32, "sint8": 8}[base] * (count or 1)
        data_element.offset += size

    def did(name, ident, size, elements, vin=False):
        x.named("DIAGNOSTIC-DATA-IDENTIFIER", name, DX)
        x.leaf("ID", str(ident))
        x.open("DATA-ELEMENTS")
        data_element.offset = 0
        for e in elements:
            data_element(*e)
        x.close("DATA-ELEMENTS")
        x.leaf("DID-SIZE", str(size))
        if vin:
            x.leaf("REPRESENTS-VIN", "true")
        x.close("DIAGNOSTIC-DATA-IDENTIFIER")

    did("DID_VIN", 0xF190, 17, [("VIN", "uint8", None, 17)], vin=True)
    did("DID_ActiveSession", 0xF186, 1, [("ActiveSession", "uint8")])
    did("DID_VehicleSpeed", 0x0100, 2, [("VehicleSpeed", "uint16", "CM_Speed")])
    did("DID_BatteryStatus", 0x0101, 3, [("Voltage", "uint8", "CM_Voltage"), ("Current", "uint16")])
    did("DID_OutsideTemperature", 0x0102, 1, [("OutsideTemperature", "uint8", "CM_Temp")])
    did("DID_DoorStatus", 0x0103, 1, [("DriverDoor", "uint8", "CM_DoorState")])
    did("DID_EcuSerialNumber", 0xF18C, 20, [("SerialNumber", "uint8", None, 20, True)])

    def routine(name, ident, start, stop, results):
        x.named("DIAGNOSTIC-ROUTINE", name, DX)
        x.leaf("ID", str(ident))
        if results:
            x.named("REQUEST-RESULT", "RequestResult", f"{DX}/{name}")
            x.open("RESPONSES")
            data_element.offset = 0
            data_element(f"{name}_Result", "uint8")
            x.close("RESPONSES")
            x.close("REQUEST-RESULT")
        if start:
            x.named("START", "Start", f"{DX}/{name}")
            x.open("REQUESTS")
            data_element.offset = 0
            data_element(f"{name}_Address", "uint32")
            x.close("REQUESTS")
            x.open("RESPONSES")
            data_element.offset = 0
            data_element(f"{name}_Status", "uint8")
            x.close("RESPONSES")
            x.close("START")
        if stop:
            x.named("STOP", "Stop", f"{DX}/{name}")
            x.close("STOP")
        x.close("DIAGNOSTIC-ROUTINE")

    routine("EraseMemory", 0xFF00, True, False, True)
    routine("SelfTest", 0x0201, True, True, True)

    # service classes (common properties), one per kind
    classes = {
        "DIAGNOSTIC-SESSION-CONTROL-CLASS": "SessionControlClass",
        "DIAGNOSTIC-ECU-RESET-CLASS": "EcuResetClass",
        "DIAGNOSTIC-SECURITY-ACCESS-CLASS": "SecurityAccessClass",
        "DIAGNOSTIC-READ-DATA-BY-IDENTIFIER-CLASS": "ReadDidClass",
        "DIAGNOSTIC-WRITE-DATA-BY-IDENTIFIER-CLASS": "WriteDidClass",
        "DIAGNOSTIC-ROUTINE-CONTROL-CLASS": "RoutineControlClass",
        "DIAGNOSTIC-IO-CONTROL-CLASS": "IoControlClass",
        "DIAGNOSTIC-READ-DTC-INFORMATION-CLASS": "ReadDtcClass",
        "DIAGNOSTIC-CLEAR-DIAGNOSTIC-INFORMATION-CLASS": "ClearDtcClass",
        "DIAGNOSTIC-COM-CONTROL-CLASS": "ComControlClass",
        "DIAGNOSTIC-CONTROL-DTC-SETTING-CLASS": "DtcSettingClass",
        "DIAGNOSTIC-REQUEST-DOWNLOAD-CLASS": "RequestDownloadClass",
    }
    for tag, name in classes.items():
        x.named(tag, name, DX)
        x.w(ref("ACCESS-PERMISSION-REF", "DIAGNOSTIC-ACCESS-PERMISSION", f"{DX}/AP_AllSessions"))
        x.close(tag)

    instances = []

    def inst(tag, name, cls_ref_tag, cls_tag, perm, body):
        instances.append((tag, name))
        x.named(tag, name, DX)
        if perm:
            x.w(ref("ACCESS-PERMISSION-REF", "DIAGNOSTIC-ACCESS-PERMISSION", f"{DX}/{perm}"))
        body()
        x.w(ref(cls_ref_tag, cls_tag, f"{DX}/{classes[cls_tag]}"))
        x.close(tag)

    for s in ("Default", "Programming", "Extended"):
        inst("DIAGNOSTIC-SESSION-CONTROL", f"SessionControl_{s}", "SESSION-CONTROL-CLASS-REF", "DIAGNOSTIC-SESSION-CONTROL-CLASS", "AP_AllSessions",
             lambda s=s: x.w(ref("DIAGNOSTIC-SESSION-REF", "DIAGNOSTIC-SESSION", f"{DX}/{s}")))

    x.named("DIAGNOSTIC-ECU-RESET", "EcuReset_HardReset", DX)
    x.leaf("CATEGORY", "HARD_RESET")
    x.w(ref("ACCESS-PERMISSION-REF", "DIAGNOSTIC-ACCESS-PERMISSION", f"{DX}/AP_Extended"))
    x.w(ref("ECU-RESET-CLASS-REF", "DIAGNOSTIC-ECU-RESET-CLASS", f"{DX}/EcuResetClass"))
    x.close("DIAGNOSTIC-ECU-RESET")
    instances.append(("DIAGNOSTIC-ECU-RESET", "EcuReset_HardReset"))
    x.named("DIAGNOSTIC-ECU-RESET", "EcuReset_Custom", DX)
    x.leaf("CATEGORY", "CUSTOM")
    x.w(ref("ACCESS-PERMISSION-REF", "DIAGNOSTIC-ACCESS-PERMISSION", f"{DX}/AP_Extended"))
    x.leaf("CUSTOM-SUB-FUNCTION-NUMBER", "65")
    x.w(ref("ECU-RESET-CLASS-REF", "DIAGNOSTIC-ECU-RESET-CLASS", f"{DX}/EcuResetClass"))
    x.close("DIAGNOSTIC-ECU-RESET")
    instances.append(("DIAGNOSTIC-ECU-RESET", "EcuReset_Custom"))

    for lvl, seed, perm in (("Level1", 1, "AP_Extended"), ("Level3", 5, "AP_Programming_L3")):
        def body(lvl=lvl, seed=seed):
            x.leaf("REQUEST-SEED-ID", str(seed))
            x.w(ref("SECURITY-ACCESS-CLASS-REF", "DIAGNOSTIC-SECURITY-ACCESS-CLASS", f"{DX}/SecurityAccessClass"))
            x.w(ref("SECURITY-LEVEL-REF", "DIAGNOSTIC-SECURITY-LEVEL", f"{DX}/{lvl}"))
        instances.append(("DIAGNOSTIC-SECURITY-ACCESS", f"SecurityAccess_{lvl}"))
        x.named("DIAGNOSTIC-SECURITY-ACCESS", f"SecurityAccess_{lvl}", DX)
        x.w(ref("ACCESS-PERMISSION-REF", "DIAGNOSTIC-ACCESS-PERMISSION", f"{DX}/{perm}" if not (broken and lvl == "Level3") else f"{DX}/AP_Missing"))
        body()
        x.close("DIAGNOSTIC-SECURITY-ACCESS")

    for d in ("VIN", "ActiveSession", "VehicleSpeed", "BatteryStatus", "OutsideTemperature", "DoorStatus", "EcuSerialNumber"):
        target = f"{DX}/DID_{d}" if not (broken and d == "VehicleSpeed") else f"{DX}/DID_Missing"
        inst("DIAGNOSTIC-READ-DATA-BY-IDENTIFIER", f"Read_{d}", "READ-CLASS-REF", "DIAGNOSTIC-READ-DATA-BY-IDENTIFIER-CLASS", "AP_AllSessions",
             lambda target=target: x.w(ref("DATA-IDENTIFIER-REF", "DIAGNOSTIC-DATA-IDENTIFIER", target)))
    inst("DIAGNOSTIC-WRITE-DATA-BY-IDENTIFIER", "Write_VIN", "WRITE-CLASS-REF", "DIAGNOSTIC-WRITE-DATA-BY-IDENTIFIER-CLASS", "AP_Extended_L1",
         lambda: x.w(ref("DATA-IDENTIFIER-REF", "DIAGNOSTIC-DATA-IDENTIFIER", f"{DX}/DID_VIN")))
    inst("DIAGNOSTIC-ROUTINE-CONTROL", "RoutineControl_EraseMemory", "ROUTINE-CONTROL-CLASS-REF", "DIAGNOSTIC-ROUTINE-CONTROL-CLASS", "AP_Programming_L3",
         lambda: x.w(ref("ROUTINE-REF", "DIAGNOSTIC-ROUTINE", f"{DX}/EraseMemory")))
    inst("DIAGNOSTIC-ROUTINE-CONTROL", "RoutineControl_SelfTest", "ROUTINE-CONTROL-CLASS-REF", "DIAGNOSTIC-ROUTINE-CONTROL-CLASS", "AP_Extended",
         lambda: x.w(ref("ROUTINE-REF", "DIAGNOSTIC-ROUTINE", f"{DX}/SelfTest")))

    def io_body():
        x.w(ref("DATA-IDENTIFIER-REF", "DIAGNOSTIC-DATA-IDENTIFIER", f"{DX}/DID_DoorStatus"))
        x.leaf("FREEZE-CURRENT-STATE", "false")
    instances.append(("DIAGNOSTIC-IO-CONTROL", "IoControl_DoorStatus"))
    x.named("DIAGNOSTIC-IO-CONTROL", "IoControl_DoorStatus", DX)
    x.w(ref("ACCESS-PERMISSION-REF", "DIAGNOSTIC-ACCESS-PERMISSION", f"{DX}/AP_Extended"))
    io_body()
    x.w(ref("IO-CONTROL-CLASS-REF", "DIAGNOSTIC-IO-CONTROL-CLASS", f"{DX}/IoControlClass"))
    x.leaf("RESET-TO-DEFAULT", "true")
    x.leaf("SHORT-TERM-ADJUSTMENT", "true")
    x.close("DIAGNOSTIC-IO-CONTROL")

    instances.append(("DIAGNOSTIC-READ-DTC-INFORMATION", "ReadDtc_ByStatusMask"))
    x.named("DIAGNOSTIC-READ-DTC-INFORMATION", "ReadDtc_ByStatusMask", DX)
    x.leaf("CATEGORY", "REPORT_DTC_BY_STATUS_MASK")
    x.w(ref("READ-DTC-INFORMATION-CLASS-REF", "DIAGNOSTIC-READ-DTC-INFORMATION-CLASS", f"{DX}/ReadDtcClass"))
    x.close("DIAGNOSTIC-READ-DTC-INFORMATION")
    inst("DIAGNOSTIC-CLEAR-DIAGNOSTIC-INFORMATION", "ClearDiagnosticInformation", "CLEAR-DIAGNOSTIC-INFORMATION-CLASS-REF",
         "DIAGNOSTIC-CLEAR-DIAGNOSTIC-INFORMATION-CLASS", None, lambda: None)

    instances.append(("DIAGNOSTIC-COM-CONTROL", "CommunicationControl_DisableRxAndTx"))
    x.named("DIAGNOSTIC-COM-CONTROL", "CommunicationControl_DisableRxAndTx", DX)
    x.leaf("CATEGORY", "DISABLE_RX_AND_TX")
    x.w(ref("ACCESS-PERMISSION-REF", "DIAGNOSTIC-ACCESS-PERMISSION", f"{DX}/AP_Extended"))
    x.w(ref("COM-CONTROL-CLASS-REF", "DIAGNOSTIC-COM-CONTROL-CLASS", f"{DX}/ComControlClass"))
    x.close("DIAGNOSTIC-COM-CONTROL")

    instances.append(("DIAGNOSTIC-CONTROL-DTC-SETTING", "ControlDtcSetting_Off"))
    x.named("DIAGNOSTIC-CONTROL-DTC-SETTING", "ControlDtcSetting_Off", DX)
    x.w(ref("ACCESS-PERMISSION-REF", "DIAGNOSTIC-ACCESS-PERMISSION", f"{DX}/AP_Extended"))
    x.w(ref("DTC-SETTING-CLASS-REF", "DIAGNOSTIC-CONTROL-DTC-SETTING-CLASS", f"{DX}/DtcSettingClass"))
    x.leaf("DTC-SETTING-PARAMETER", "2")
    x.close("DIAGNOSTIC-CONTROL-DTC-SETTING")

    inst("DIAGNOSTIC-REQUEST-DOWNLOAD", "RequestDownload", "REQUEST-DOWNLOAD-CLASS-REF", "DIAGNOSTIC-REQUEST-DOWNLOAD-CLASS", "AP_Programming_L3", lambda: None)

    # diagnostic connection (lives with the DoIP config: absent in minimal)
    if not minimal:
        connection(x, broken)

    # the service table and the contribution set
    x.named("DIAGNOSTIC-SERVICE-TABLE", "BCM_ServiceTable", DX)
    if not minimal:
        x.open("DIAGNOSTIC-CONNECTIONS")
        x.open("DIAGNOSTIC-CONNECTION-REF-CONDITIONAL")
        x.w(ref("DIAGNOSTIC-CONNECTION-REF", "DIAGNOSTIC-CONNECTION", f"{DX}/BCM_DoIP"))
        x.close("DIAGNOSTIC-CONNECTION-REF-CONDITIONAL")
        x.close("DIAGNOSTIC-CONNECTIONS")
    x.w(ref("ECU-INSTANCE-REF", "ECU-INSTANCE", "/BCM/System/BCM"))
    x.leaf("PROTOCOL-KIND", "UDS")
    x.open("SERVICE-INSTANCE-REFS")
    for tag, name in instances:
        x.w(ref("SERVICE-INSTANCE-REF", tag, f"{DX}/{name}"))
    x.close("SERVICE-INSTANCE-REFS")
    x.close("DIAGNOSTIC-SERVICE-TABLE")

    x.named("DIAGNOSTIC-CONTRIBUTION-SET", "BCM_Contribution", DX)
    x.open("ECU-INSTANCE-REFS")
    x.w(ref("ECU-INSTANCE-REF", "ECU-INSTANCE", "/BCM/System/BCM"))
    x.close("ECU-INSTANCE-REFS")
    x.open("SERVICE-TABLES")
    x.open("DIAGNOSTIC-SERVICE-TABLE-REF-CONDITIONAL")
    x.w(ref("DIAGNOSTIC-SERVICE-TABLE-REF", "DIAGNOSTIC-SERVICE-TABLE", f"{DX}/BCM_ServiceTable"))
    x.close("DIAGNOSTIC-SERVICE-TABLE-REF-CONDITIONAL")
    x.close("SERVICE-TABLES")
    x.close("DIAGNOSTIC-CONTRIBUTION-SET")

    x.close("ELEMENTS")
    x.close("AR-PACKAGE")
    x.close("AR-PACKAGES")
    x.close("AR-PACKAGE")
    x.close("AR-PACKAGES")
    x.close("AUTOSAR")
    return x.text()


def connection(x, broken):
    x.named("DIAGNOSTIC-CONNECTION", "BCM_DoIP", DX)
    x.open("FUNCTIONAL-REQUEST-REFS")
    x.w(ref("FUNCTIONAL-REQUEST-REF", "TP-CONNECTION-IDENT", "/BCM/System/DoIpTpConfig/Conn_Func"))
    x.close("FUNCTIONAL-REQUEST-REFS")
    phys = "/BCM/System/DoIpTpConfig/Conn_Phys" if not broken else "/BCM/System/DoIpTpConfig/Conn_Missing"
    x.w(ref("PHYSICAL-REQUEST-REF", "TP-CONNECTION-IDENT", phys))
    x.w(ref("RESPONSE-REF", "TP-CONNECTION-IDENT", "/BCM/System/DoIpTpConfig/Conn_Resp"))
    x.close("DIAGNOSTIC-CONNECTION")


def main():
    (HERE / "synthetic-dext.arxml").write_text(build(), encoding="utf-8")
    (HERE / "synthetic-dext-minimal.arxml").write_text(build(minimal=True), encoding="utf-8")
    (HERE / "broken-refs-dext.arxml").write_text(build(broken=True), encoding="utf-8")


if __name__ == "__main__":
    main()
