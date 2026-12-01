"""Control an Android phone's torch from Python.

The phone opens a web page served by this module (in Chrome) and the page
switches the torch on/off as the state changes here. State changes are pushed
to the page with Server-Sent Events. Standard library only.

Typical setup over USB (no Wi-Fi needed, and localhost lets Chrome use the camera
without HTTPS):

    adb reverse tcp:8765 tcp:8765
    python phone_torch.py
    # on the phone: open http://localhost:8765 in Chrome and tap Start
"""

import argparse
import json
import queue
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

PAGE_PATH = Path(__file__).resolve().parent / "torch.html"
KEEPALIVE_SECONDS = 15


class PhoneTorch:
    """Torch state plus a tiny HTTP/SSE server that the phone page listens to."""

    def __init__(self):
        self._anybody_here = False
        self._lock = threading.Lock()
        self._clients: list[queue.Queue] = []
        self._server = None

    @property
    def anybody_here(self) -> bool:
        """True = someone detected = torch ON. Set this from the rest of the project."""
        return self._anybody_here

    @anybody_here.setter
    def anybody_here(self, value: bool):
        value = bool(value)
        with self._lock:
            if value == self._anybody_here:
                return  # no change, nothing to send
            self._anybody_here = value
            for q in self._clients:
                q.put(value)

    def toggle(self):
        self.anybody_here = not self.anybody_here

    @property
    def client_count(self) -> int:
        with self._lock:
            return len(self._clients)

    def _subscribe(self) -> queue.Queue:
        q = queue.Queue()
        with self._lock:
            self._clients.append(q)
            q.put(self._anybody_here)  # send current state right after connecting
        return q

    def _unsubscribe(self, q: queue.Queue):
        with self._lock:
            if q in self._clients:
                self._clients.remove(q)

    def start(self, port: int = 8765, host: str = "0.0.0.0"):
        """Start the server in a background (daemon) thread."""
        handler = _make_handler(self)
        self._server = ThreadingHTTPServer((host, port), handler)
        self._server.daemon_threads = True
        thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        thread.start()
        return thread

    def stop(self):
        if self._server is not None:
            self._server.shutdown()
            self._server.server_close()
            self._server = None


def _make_handler(torch: PhoneTorch):
    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path in ("/", "/index.html"):
                self._serve_page()
            elif self.path == "/events":
                self._serve_events()
            elif self.path == "/state":
                self._send(200, "application/json",
                           json.dumps({"anybody_here": torch.anybody_here}).encode())
            else:
                self._send(404, "text/plain", b"not found")

        def _send(self, code, content_type, body: bytes):
            self.send_response(code)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(body)

        def _serve_page(self):
            try:
                body = PAGE_PATH.read_bytes()
            except OSError:
                self._send(500, "text/plain", b"torch.html missing")
                return
            self._send(200, "text/html; charset=utf-8", body)

        def _serve_events(self):
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Cache-Control", "no-store")
            self.send_header("Connection", "keep-alive")
            self.end_headers()
            q = torch._subscribe()
            print(f"\n[torch] phone connected ({torch.client_count} client(s))")
            try:
                while True:
                    try:
                        value = q.get(timeout=KEEPALIVE_SECONDS)
                        msg = f"data: {'on' if value else 'off'}\n\n"
                    except queue.Empty:
                        msg = ": keepalive\n\n"
                    self.wfile.write(msg.encode())
                    self.wfile.flush()
            except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError):
                pass
            finally:
                torch._unsubscribe(q)
                print(f"\n[torch] phone disconnected ({torch.client_count} client(s))")

        def log_message(self, format, *args):
            pass  # keep the console clean

    return Handler


def read_keys():
    """Yield single key presses without waiting for Enter (Linux, macOS, Windows).

    If stdin is not a terminal, falls back to line input: an empty line (Enter)
    is reported as a space.
    """
    if not sys.stdin.isatty():
        for line in sys.stdin:
            yield line.strip()[:1] or " "
        return

    if sys.platform == "win32":
        import msvcrt
        while True:
            ch = msvcrt.getwch()
            if ch == "\x03":  # Ctrl+C
                raise KeyboardInterrupt
            yield ch
    else:
        import termios
        import tty
        fd = sys.stdin.fileno()
        old_settings = termios.tcgetattr(fd)
        try:
            tty.setcbreak(fd)  # keys arrive immediately, Ctrl+C still works
            while True:
                ch = sys.stdin.read(1)
                if not ch:
                    return
                yield ch
        finally:
            termios.tcsetattr(fd, termios.TCSADRAIN, old_settings)


def main():
    parser = argparse.ArgumentParser(description="Control an Android phone torch")
    parser.add_argument("--port", type=int, default=8765, help="HTTP port (default 8765)")
    args = parser.parse_args()

    torch = PhoneTorch()
    try:
        torch.start(port=args.port)
    except OSError as e:
        print(f"Cannot start server on port {args.port}: {e}")
        sys.exit(1)

    print(f"Server running on port {args.port}.")
    print("USB setup (phone plugged in, USB debugging on):")
    print(f"  adb reverse tcp:{args.port} tcp:{args.port}")
    print(f"  then open http://localhost:{args.port} in Chrome on the phone and tap Start")
    print("SPACE = toggle anybody_here (torch on/off), q = quit")
    print(f"anybody_here = {torch.anybody_here}")

    try:
        for key in read_keys():
            if key == " ":
                torch.toggle()
                state = "ON" if torch.anybody_here else "OFF"
                print(f"anybody_here = {torch.anybody_here} -> torch {state} "
                      f"({torch.client_count} phone(s))")
            elif key.lower() == "q":
                break
    except KeyboardInterrupt:
        pass
    finally:
        torch.anybody_here = False
        torch.stop()
        print("\nBye")


if __name__ == "__main__":
    main()
