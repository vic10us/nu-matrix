"""ASIO host back-end, end to end without any VB-Audio component: engine A (internal clock) serves
VASIO8 under a private name; engine B opens the clone driver nm_vasio.dll (pointed at A) as its master
ASIO device and serves its own VASIO8; a tone host on B plays 0.25 DC on out 1 and reads in 2.
Path: B.VASIO8.IN1 -6 dB -> ASIO32.OUT1 -> A.VASIO8.IN1 -> A.VASIO8.OUT2 -> ASIO32.IN2 -> B.VASIO8.OUT2.
Expected peak 0.125297 (0.25 * 10^(-6/20)); B runs on the device clock."""
import os, subprocess, sys, time
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from vban_text import VbanText
HERE = os.path.dirname(os.path.abspath(__file__))
R = os.path.abspath(os.path.join(HERE, "..", ".."))
T = os.path.join(R, "target", "release")
S = os.path.dirname(os.path.abspath(__file__))
CLSID = "{C9355BD3-4122-463B-A0E8-4F424CE53019}"
MAP = "VBVASIOClientV2{33E151FF-AA05-4f03-8285-9444FB933638}"
def env(m): e = dict(os.environ); e["NM_VASIO_MAPPING"] = m; return e
a = subprocess.Popen([T + r"\nm-matrix.exe", "--mapping-prefix", "nmA_", "--port", "6991", "--seconds", "14"], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
time.sleep(1.0)
VbanText(port=6991).send("Point(VASIO8.IN[1],VASIO8.OUT[2]).dBGain = 0;")
b = subprocess.Popen([T + r"\nm-matrix.exe", "--settings", S + r"\asio_master.xml", "--asio-dll", CLSID + "=" + T + r"\nm_vasio.dll",
                      "--mapping-prefix", "nmB_", "--port", "6992", "--seconds", "10"], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, env=env("nmA_" + MAP))
time.sleep(1.5)
vb = VbanText(port=6992)
vb.send("Point(VASIO8.IN[1],ASIO32.OUT[1]).dBGain = -6;")
vb.send("Point(ASIO32.IN[2],VASIO8.OUT[2]).dBGain = 0;")
print(vb.request("Point(VASIO8.IN[1],ASIO32.OUT[1]).dBGain = ?;"))
e = env("nmB_" + MAP); e["PROBE_TONE"] = "1"; e["PROBE_SECONDS"] = "5"
p = subprocess.run([T + r"\nm-probe.exe", "--attach", T + r"\nm_vasio.dll", "VASIO8", CLSID], capture_output=True, text=True, env=e)
print("--- probe\n" + p.stdout + p.stderr)
print("--- B\n" + b.communicate()[0])
print("--- A\n" + a.communicate()[0])
