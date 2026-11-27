"""MME back-end, end to end: WIN1.OUT (MME master, 1024-sample blocks) renders to "Realtek Digital Output" and WIN1.IN
captures it back in WASAPI loopback mode (test aid). Signal kept at about -98 dBFS DC on the device:
VASIO8.IN1 -80 dB -> WIN1.OUT1 -> loopback -> WIN1.IN1 +24 dB -> VASIO8.OUT2. Expected peak
0.25 * 10^(-56/20) = 0.000396; engine cycles follow the device clock (1024-frame MME blocks)."""
import os, subprocess, sys, time
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from vban_text import VbanText
HERE = os.path.dirname(os.path.abspath(__file__))
R = os.path.abspath(os.path.join(HERE, "..", ".."))
T = os.path.join(R, "target", "release")
S = os.path.dirname(os.path.abspath(__file__))
CLSID = "{C9355BD3-4122-463B-A0E8-4F424CE53019}"
MAP = "VBVASIOClientV2{33E151FF-AA05-4f03-8285-9444FB933638}"
c = subprocess.Popen([T + r"\nm-matrix.exe", "--settings", S + r"\mme_loopback.xml", "--mapping-prefix", "nmC_", "--port", "6993", "--seconds", "10", "--wdm-loopback"],
                     stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
time.sleep(1.5)
v = VbanText(port=6993)
v.send("Point(VASIO8.IN[1],WIN1.OUT[1]).dBGain = -80;")
v.send("Point(WIN1.IN[1],VASIO8.OUT[2]).dBGain = 24;")
e = dict(os.environ); e["NM_VASIO_MAPPING"] = "nmC_" + MAP; e["PROBE_TONE"] = "1"; e["PROBE_SECONDS"] = "5"
p = subprocess.run([T + r"\nm-probe.exe", "--attach", T + r"\nm_vasio.dll", "VASIO8", CLSID], capture_output=True, text=True, env=e)
print("--- probe\n" + p.stdout + p.stderr)
print("--- C\n" + c.communicate()[0])
