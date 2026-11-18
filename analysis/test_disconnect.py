"""Saturate the four server permits, then close one response pipe."""
import fcntl
import os
import select
import struct
import subprocess
import tempfile
import time
from contextlib import ExitStack


def frame(kind, client):
    data = b"" if kind == 4 else bytes(3)
    checksum = 2166136261
    for byte in data:
        checksum = ((checksum ^ byte) * 16777619) & 0xffffffff
    return struct.pack("=10IQ", 0x49504331, kind, client, 0, 0, 1, 1, 3, len(data), checksum, 0) + data


def check(server):
    with tempfile.TemporaryDirectory() as d, ExitStack() as stack:
        requests, replies, inherited = [], [], []
        for client in range(1, 5):
            read, write = os.pipe()
            response, send = os.pipe()
            inherited.extend((read, send))
            for fd in (read, write, send):
                stack.callback(os.close, fd)
            requests.append(write)
            replies.append(stack.enter_context(os.fdopen(response, "rb")))
            os.write(write, frame(1, client))

        # One worker preserves order. Stall the responder on ID 1 until all four requests arrive.
        first = inherited[1]
        size = fcntl.fcntl(first, fcntl.F_GETPIPE_SZ)
        if os.write(first, bytes(size)) != size:
            raise AssertionError("could not fill response pipe")
        fds = "".join(f"{r}:{w}," for r, w in zip(inherited[::2], inherited[1::2]))
        proc = subprocess.Popen(
            [server, "--ipc=pipe", "--size=1", "--clients=4", "--workers=1", "--count=1", f"--key={d}/key"],
            pass_fds=inherited, env=dict(os.environ, IPCFF_PIPE_FDS=fds), stdout=subprocess.PIPE)
        try:
            deadline = time.monotonic() + 5
            while select.select(inherited[::2], [], [], 0)[0]:
                if proc.poll() is not None or time.monotonic() > deadline:
                    raise AssertionError("server did not accept all four requests")
                time.sleep(0.001)
            replies[0].close()
            for client, response in enumerate(replies[1:], 2):
                expected = frame(2, client)
                assert select.select([response], [], [], 5)[0]
                assert response.read(len(expected)) == expected
            for client, write in enumerate(requests, 1):
                os.write(write, frame(4, client))
            out, _ = proc.communicate(timeout=5)
            assert proc.returncode == 0 and out.strip() == b"server: responses=3", out
        finally:
            proc.kill()
            proc.wait()


if __name__ == "__main__":
    for lang in ("c", "rust"):
        check(f"build/{lang}/server")
        print(lang, "four permits occupied, EPIPE excluded, three successful responses")
