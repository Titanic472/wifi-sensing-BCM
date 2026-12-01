"""
Serwer panelu: pliki statyczne, strumien SSE i komendy (tylko biblioteka standardowa).

GET  /            -> static/index.html
GET  /static/...  -> pliki frontendu
GET  /stream      -> Server-Sent Events: najpierw "init", potem przyrosty "tick"
POST /api/key     -> {"key": "k" | "0" | "1" | "2"}, jak klawisze w starym oknie wykresow
"""

from __future__ import annotations

import json
import queue
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlsplit

from wifi_sensing.gui import handle_key
from wifi_sensing.model import LABEL_KEYS

STATIC_DIR = Path(__file__).resolve().parent / "static"
ALLOWED_KEYS = frozenset({"k", *LABEL_KEYS})
CONTENT_TYPES = {
    ".html": "text/html; charset=utf-8",
    ".css": "text/css; charset=utf-8",
    ".js": "text/javascript; charset=utf-8",
    ".svg": "image/svg+xml",
    ".json": "application/json",
    ".ico": "image/x-icon",
    ".png": "image/png",
}
KEEPALIVE_S = 15.0
CLIENT_QUEUE = 64
MAX_BODY = 1024


def encode(message):
    return json.dumps(message, separators=(",", ":"), ensure_ascii=False, default=str)


class Hub:
    """
    Jeden watek nadawcy: co 1/rate_hz s pyta most o przyrost, koduje JSON raz
    i rozsyla do wszystkich klientow. Wolny klient (pelna kolejka) dostaje
    zamiast zaleglosci swieze "init", wiec nie blokuje reszty.
    """

    def __init__(self, bridge, rate_hz=15.0):
        self.bridge = bridge
        self.interval = 1.0 / float(rate_hz)
        self._clients = set()
        self._lock = threading.Lock()
        self._stop = threading.Event()
        self._thread = None

    def register(self):
        q = queue.Queue(maxsize=CLIENT_QUEUE)
        with self._lock:
            q.put_nowait(encode(self.bridge.init_message()))
            self._clients.add(q)
        return q

    def unregister(self, q):
        with self._lock:
            self._clients.discard(q)

    @property
    def client_count(self):
        with self._lock:
            return len(self._clients)

    def tick(self):
        """Jeden przebieg nadawcy (osobno, zeby dalo sie testowac bez watku)."""
        with self._lock:
            message = self.bridge.next_update()
            if message is None or not self._clients:
                return message
            data = encode(message)
            resync = None
            for q in self._clients:
                try:
                    q.put_nowait(data)
                except queue.Full:
                    if resync is None:
                        resync = encode(self.bridge.init_message())
                    _drain(q)
                    q.put_nowait(resync)
        return message

    def start(self):
        self._thread = threading.Thread(target=self._run, name="frontend-hub", daemon=True)
        self._thread.start()

    def _run(self):
        while not self._stop.wait(self.interval):
            try:
                self.tick()
            except Exception as e:  # noqa: BLE001 - panel nie moze zatrzymac sie po cichu
                print(f"[PANEL] Blad nadawcy: {type(e).__name__}: {e}")

    def stop(self):
        self._stop.set()
        if self._thread is not None:
            self._thread.join(timeout=2.0)
        with self._lock:
            clients = list(self._clients)
        for q in clients:
            _drain(q)
            q.put_nowait(None)  # konczy petle SSE


def _drain(q):
    while True:
        try:
            q.get_nowait()
        except queue.Empty:
            return


class PanelServer:
    """HTTP + SSE w watku w tle. Port 0 = wolny port (testy)."""

    def __init__(self, bridge, pipeline, host="127.0.0.1", port=8080, rate_hz=15.0,
                 static_dir=STATIC_DIR):
        self.pipeline = pipeline
        self.static_dir = Path(static_dir).resolve()
        self.hub = Hub(bridge, rate_hz)
        self.httpd = ThreadingHTTPServer((host, port), _make_handler(self))
        self.httpd.daemon_threads = True
        self._thread = None

    @property
    def url(self):
        host, port = self.httpd.server_address[:2]
        shown = "localhost" if host in ("127.0.0.1", "0.0.0.0", "::", "::1") else host
        return f"http://{shown}:{port}/"

    def start(self):
        self.hub.start()
        self._thread = threading.Thread(target=self.httpd.serve_forever,
                                        name="frontend-http", daemon=True)
        self._thread.start()
        return self

    def stop(self):
        self.hub.stop()
        self.httpd.shutdown()
        self.httpd.server_close()


def _make_handler(server):
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def do_GET(self):
            path = urlsplit(self.path).path
            if path in ("/", "/index.html"):
                self._serve_file("index.html")
            elif path.startswith("/static/"):
                self._serve_file(path[len("/static/"):])
            elif path == "/stream":
                self._serve_stream()
            else:
                self._send(404, "text/plain; charset=utf-8", b"nie znaleziono")

        def do_POST(self):
            if urlsplit(self.path).path != "/api/key":
                self._send(404, "text/plain; charset=utf-8", b"nie znaleziono")
                return
            if not self._same_origin():
                self._json(403, {"ok": False, "error": "obce zrodlo"})
                return
            content_type = self.headers.get("Content-Type", "").split(";")[0].strip()
            if content_type != "application/json":
                self._json(415, {"ok": False, "error": "wymagany application/json"})
                return
            try:
                length = int(self.headers.get("Content-Length", "0"))
            except ValueError:
                length = -1
            if not 0 < length <= MAX_BODY:
                self._json(400, {"ok": False, "error": "zla dlugosc"})
                return
            try:
                key = json.loads(self.rfile.read(length)).get("key")
            except (ValueError, AttributeError):
                self._json(400, {"ok": False, "error": "zly JSON"})
                return
            if key not in ALLOWED_KEYS:
                self._json(400, {"ok": False, "error": "nieznany klawisz"})
                return
            handle_key(server.pipeline, key)
            self._json(200, {"ok": True, "key": key})

        # ------------------------------------------------------------

        def _same_origin(self):
            """Komendy tylko ze strony panelu (ochrona przed obcymi stronami w przegladarce)."""
            origin = self.headers.get("Origin")
            if origin is None:
                return True
            return urlsplit(origin).netloc == self.headers.get("Host")

        def _serve_file(self, relative):
            root = server.static_dir
            target = (root / relative).resolve()
            if root not in target.parents or not target.is_file():
                self._send(404, "text/plain; charset=utf-8", b"nie znaleziono")
                return
            content_type = CONTENT_TYPES.get(target.suffix.lower(), "application/octet-stream")
            self._send(200, content_type, target.read_bytes())

        def _serve_stream(self):
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream; charset=utf-8")
            self.send_header("Cache-Control", "no-store")
            self.send_header("Connection", "keep-alive")
            self.send_header("X-Accel-Buffering", "no")
            self.end_headers()
            q = server.hub.register()
            try:
                self.wfile.write(b"retry: 1000\n\n")
                while True:
                    try:
                        data = q.get(timeout=KEEPALIVE_S)
                    except queue.Empty:
                        self.wfile.write(b": keepalive\n\n")
                        self.wfile.flush()
                        continue
                    if data is None:
                        return
                    self.wfile.write(b"data: " + data.encode("utf-8") + b"\n\n")
                    self.wfile.flush()
            except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError):
                pass
            finally:
                server.hub.unregister(q)
                self.close_connection = True

        def _json(self, code, payload):
            self._send(code, "application/json; charset=utf-8",
                       json.dumps(payload).encode("utf-8"))

        def _send(self, code, content_type, body):
            self.send_response(code)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-cache")
            self.send_header("X-Content-Type-Options", "nosniff")
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, format, *args):
            pass  # konsola zostaje dla komunikatow backendu

    return Handler
