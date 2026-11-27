"""VBAN-TEXT client for driving VB-Audio Matrix.

Packet: 'VBAN' | 0x40|sr_index | nbs=0 | nbc=0 | fmt | name[16] | frame u32 | text
fmt high nibble: 0x00 = ANSI code page, 0x10 = UTF-8, 0x20 = UTF-16.
Replies arrive as VBAN service packets (sub-protocol 0x60) named "Request Reply".
"""
import socket
import struct
import time


class VbanText:
    def __init__(self, host="127.0.0.1", port=6980, stream="Command1", local_port=0):
        self.addr = (host, port)
        self.stream = stream.encode("ascii")[:16].ljust(16, b"\0")
        self.frame = 0
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.sock.bind(("127.0.0.1", local_port))
        self.sock.settimeout(0.05)

    def send(self, text: str):
        hdr = b"VBAN" + bytes([0x40, 0, 0, 0x10]) + self.stream + struct.pack("<I", self.frame)
        self.frame += 1
        self.sock.sendto(hdr + text.encode("utf-8"), self.addr)

    def replies(self, wait=0.4):
        """Collects reply texts until `wait` seconds pass without traffic."""
        out, deadline = [], time.time() + wait
        while time.time() < deadline:
            try:
                data, _ = self.sock.recvfrom(65536)
            except (socket.timeout, ConnectionResetError):
                continue
            if len(data) >= 28 and data[:4] == b"VBAN":
                out.append(data[28:].split(b"\0")[0].decode("utf-8", "replace"))
                deadline = time.time() + wait
        return out

    def request(self, text: str, wait=0.4):
        self.send(text)
        return self.replies(wait)


if __name__ == "__main__":
    import sys
    v = VbanText()
    for r in v.request(" ".join(sys.argv[1:]) or "Point(ASIO128.IN[1],ASIO128.OUT[1]).dBGain = ?;"):
        print(r)
