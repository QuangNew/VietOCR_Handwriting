"""Local µStreamer adapter. Only the authenticated Rust gateway fans out frames."""

import argparse
import ctypes as ct
import http.client
import json
import logging
import os
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from queue import Empty, Queue
from threading import Event, Lock, Thread
from time import monotonic

LOOPBACK = "127.0.0.1"
MAX_BYTES = 4 * 1024 * 1024
# TurboJPEG needs worst-case capacity even for small compressed pages.
OUTPUT_CAPACITY = 5 * 1024 * 1024


class Scanner:
    def __init__(self, profile):
        lib = ct.CDLL(str(Path(__file__).resolve().with_name("rectify.so")))
        lib.a4_open.argtypes = [ct.c_char_p]
        lib.a4_open.restype = ct.c_void_p
        lib.a4_frame.argtypes = [
            ct.c_void_p, ct.c_char_p, ct.c_ulong, ct.c_void_p, ct.c_ulong
        ]
        lib.a4_frame.restype = ct.c_ulong
        lib.a4_close.argtypes = [ct.c_void_p]
        lib.a4_close.restype = None
        self.lib = lib
        self.output = ct.create_string_buffer(OUTPUT_CAPACITY)
        self.source = json.loads(Path(profile).read_text())["source"]
        self.handle = lib.a4_open(os.fsencode(profile))
        if not self.handle:
            raise ValueError("Invalid scanner calibration")

    def close(self):
        if self.handle:
            self.lib.a4_close(self.handle)
            self.handle = None

    def rectify(self, data):
        if not self.handle or not 16 <= len(data) <= MAX_BYTES:
            raise ValueError("Invalid camera frame")
        size = self.lib.a4_frame(self.handle, data, len(data), self.output, OUTPUT_CAPACITY)
        if not 16 <= size <= MAX_BYTES:
            raise ValueError("Invalid JPEG or unexpected source dimensions")
        return self.output[:size]


def read_frame(stream):
    # Never split a JPEG on marker bytes. UVC data can contain embedded
    # thumbnails and DMA padding. µStreamer gives each part its exact length.
    remaining = 16384
    headers = {}
    while remaining > 0:
        line = stream.readline(remaining)
        if not line:
            raise EOFError("µStreamer disconnected")
        remaining -= len(line)
        if not line.strip():
            if headers:
                break
            continue
        key, sep, value = line.partition(b":")
        if sep:
            field = key.strip().lower()
            if field in headers:
                raise ValueError("Duplicate MJPEG header")
            headers[field] = value.strip().lower()
    size = int(headers.get(b"content-length", b"0"))
    if (remaining <= 0 or not 16 <= size <= MAX_BYTES
            or headers.get(b"content-type") != b"image/jpeg"
            or headers.get(b"x-ustreamer-online") in (b"false", b"0")):
        raise ValueError("Invalid or offline MJPEG frame")
    data = stream.read(size)
    if len(data) != size:
        raise EOFError("Incomplete camera frame")
    return data


def read_latest(port, latest, stop):
    conn = http.client.HTTPConnection(LOOPBACK, port, timeout=2)
    try:
        conn.request("GET", "/stream")
        with conn.getresponse() as source:
            if source.status != 200 or source.headers.get_content_type() != "multipart/x-mixed-replace":
                raise ValueError("No MJPEG source")
            while not stop.is_set():
                frame = read_frame(source)
                # Keep draining the USB producer while OpenCV works. A slow
                # consumer must never build up a backlog of old pages.
                try:
                    latest.get_nowait()
                except Empty:
                    pass
                latest.put_nowait((monotonic(), frame))
    except (OSError, http.client.HTTPException, EOFError, ValueError) as exc:
        if not stop.is_set():
            logging.warning("Camera input stopped: %s", exc)
    finally:
        stop.set()
        conn.close()


class Handler(BaseHTTPRequestHandler):
    def setup(self):
        self.request.settimeout(3)
        super().setup()

    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.path == "/state":
            return self.state()
        if self.path != "/stream":
            return self.send_error(404)
        # Exactly one broker connection per camera. The scanner can idle
        # indefinitely without opening the webcam when nobody is watching.
        if not self.server.busy.acquire(blocking=False):
            return self.send_error(503)
        try:
            self.stream()
        except (OSError, Empty):
            pass  # viewer left, gateway restarted or source timed out
        finally:
            self.server.busy.release()

    def state(self):
        conn = http.client.HTTPConnection(LOOPBACK, self.server.source_port, timeout=0.7)
        try:
            conn.request("GET", "/state")
            with conn.getresponse() as response:
                source = json.loads(response.read(65536))["result"]["source"]
                res = source["resolution"]
                online = (response.status == 200 and source["online"] is True
                          and [res["width"], res["height"]] == self.server.scanner.source)
        except (OSError, http.client.HTTPException, KeyError, ValueError, TypeError):
            online = False
        finally:
            conn.close()
        payload = json.dumps({"result": {"source": {"online": online}}}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def stream(self):
        latest, stop = Queue(maxsize=1), Event()
        reader = Thread(target=read_latest, args=(self.server.source_port, latest, stop), daemon=True)
        reader.start()
        try:
            self.send_response(200)
            self.send_header("Content-Type", "multipart/x-mixed-replace; boundary=a4")
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            failed = 0
            while not stop.is_set():
                received, frame = latest.get(timeout=2.5)
                if stop.is_set() or monotonic() - received > 0.3:
                    continue
                try:
                    page = self.server.scanner.rectify(frame)
                    failed = 0
                except ValueError:
                    failed += 1
                    if failed >= 3:
                        logging.warning("Repeated invalid JPEGs, closing camera input")
                        break
                    continue  # never send the unprocessed frame as a fallback
                self.wfile.write(b"--a4\r\nContent-Type: image/jpeg\r\nContent-Length: %d\r\n\r\n" % len(page))
                self.wfile.write(page)
                self.wfile.write(b"\r\n")
        finally:
            stop.set()
            reader.join(timeout=0.2)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("profile", type=Path)
    parser.add_argument("--source", type=int, default=8080)
    parser.add_argument("--port", type=int, default=18080)
    parser.add_argument("--check", action="store_true", help="Check one real camera frame without writing it")
    args = parser.parse_args()
    if args.source == args.port:
        parser.error("Source and output ports must differ")
    if args.check:
        scanner = Scanner(args.profile)
        conn = http.client.HTTPConnection(LOOPBACK, args.source, timeout=4)
        try:
            conn.request("GET", "/stream")
            with conn.getresponse() as response:
                if response.status != 200:
                    raise ValueError("Camera unavailable")
                page = scanner.rectify(read_frame(response))
                print(f"A4 JPEG OK, {len(page)} bytes")
        finally:
            scanner.close()
            conn.close()
        return
    with ThreadingHTTPServer((LOOPBACK, args.port), Handler) as server:
        server.scanner = Scanner(args.profile)
        server.source_port = args.source
        server.busy = Lock()
        server.serve_forever()


if __name__ == "__main__":
    main()
