"""VBAN audio streams, end to end between two headless engines on this machine (no VB-Audio
component): A (UDP 6995) sends VBAN1 = [VASIO8.IN1, -] to B (UDP 6996); B returns its input 1 at
-6 dB on channel 2; A routes VBAN1.IN2 to VASIO8.OUT2. A tone host on A's VASIO8 plays 0.25 DC on
out 1 and reads in 2: expected 0.125297 (PCM 16-bit stream, within quantization)."""
import os, subprocess, sys, time
HERE = os.path.dirname(os.path.abspath(__file__))
R = os.path.abspath(os.path.join(HERE, "..", ".."))
T = os.path.join(R, "target", "release")
S = os.path.dirname(os.path.abspath(__file__))
CLSID = "{C9355BD3-4122-463B-A0E8-4F424CE53019}"
MAP = "VBVASIOClientV2{33E151FF-AA05-4f03-8285-9444FB933638}"
run = lambda name, f, prefix: subprocess.Popen([T + r"\nm-matrix.exe", "--settings", S + "\\" + f, "--mapping-prefix", prefix, "--seconds", "9"],
                                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
b = run("B", "vban_b.xml", "nmVB_")
a = run("A", "vban_a.xml", "nmVA_")
time.sleep(1.5)
e = dict(os.environ); e["NM_VASIO_MAPPING"] = "nmVA_" + MAP; e["PROBE_TONE"] = "1"; e["PROBE_SECONDS"] = "5"
p = subprocess.run([T + r"\nm-probe.exe", "--attach", T + r"\nm_vasio.dll", "VASIO8", CLSID], capture_output=True, text=True, env=e)
print("--- probe\n" + p.stdout + p.stderr)
print("--- A\n" + a.communicate()[0])
print("--- B\n" + b.communicate()[0])
