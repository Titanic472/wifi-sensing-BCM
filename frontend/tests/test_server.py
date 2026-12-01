"""Testy serwera panelu: pliki, komendy i strumien SSE (port 0, bez przegladarki)."""

import http.client
import json
from types import SimpleNamespace

import numpy as np
import pytest

from frontend.bridge import Bridge
from frontend.cli import build_parser
from frontend.server import CLIENT_QUEUE, Hub, PanelServer
from wifi_sensing.model import SetLabel, StartCalibration


class FakePipeline:
    snapshot = None

    def __init__(self):
        self.sent = []

    def clock(self):
        return 0.0

    def request_calibration(self):
        self.sent.append(StartCalibration())

    def set_label(self, label):
        self.sent.append(SetLabel(label))


@pytest.fixture
def server():
    pipeline = FakePipeline()
    srv = PanelServer(Bridge(pipeline), pipeline, host="127.0.0.1", port=0).start()
    yield srv
    srv.stop()


def request(srv, method, path, body=None, headers=None):
    host, port = srv.httpd.server_address[:2]
    conn = http.client.HTTPConnection(host, port, timeout=5)
    conn.request(method, path, body=body, headers=headers or {})
    res = conn.getresponse()
    data = res.read()
    conn.close()
    return res.status, res.getheader("Content-Type"), data


def post_key(srv, payload, content_type="application/json", origin=None):
    headers = {"Content-Type": content_type}
    if origin:
        headers["Origin"] = origin
    body = payload if isinstance(payload, bytes) else json.dumps(payload).encode()
    return request(srv, "POST", "/api/key", body, headers)


def test_static_files(server):
    status, ctype, body = request(server, "GET", "/")
    assert status == 200 and ctype.startswith("text/html") and b"Wi-Fi Sensing" in body
    status, ctype, _ = request(server, "GET", "/static/js/app.js")
    assert status == 200 and ctype.startswith("text/javascript")
    assert request(server, "GET", "/static/../cli.py")[0] == 404
    assert request(server, "GET", "/static/%2e%2e/cli.py")[0] == 404
    assert request(server, "GET", "/nie-ma")[0] == 404


def test_keys_send_pipeline_commands(server):
    for key in ("k", "1", "0"):
        assert post_key(server, {"key": key})[0] == 200
    assert server.pipeline.sent == [StartCalibration(), SetLabel("OBECNOSC_RUCH"), SetLabel("PUSTO")]


def test_bad_commands_are_rejected(server):
    assert post_key(server, {"key": "x"})[0] == 400
    assert post_key(server, b"nie json")[0] == 400
    assert post_key(server, ["k"])[0] == 400
    assert post_key(server, {"key": "k"}, content_type="text/plain")[0] == 415
    assert post_key(server, {"key": "k"}, origin="http://obca.strona")[0] == 403
    assert server.pipeline.sent == []


def test_stream_starts_with_init(server):
    host, port = server.httpd.server_address[:2]
    conn = http.client.HTTPConnection(host, port, timeout=5)
    conn.request("GET", "/stream")
    res = conn.getresponse()
    assert res.getheader("Content-Type").startswith("text/event-stream")
    line = b""
    while not line.startswith(b"data: "):
        line = res.fp.readline()
    message = json.loads(line[len(b"data: "):])
    assert message["type"] == "init" and "status" in message
    conn.close()


def test_slow_client_gets_fresh_init_instead_of_backlog():
    bridge = Bridge(FakePipeline())
    hub = Hub(bridge)
    q = hub.register()  # klient, ktory nic nie czyta
    for i in range(1, 201):  # wiecej przyrostow, niz miesci kolejka klienta
        bridge.observe(SimpleNamespace(
            frame=SimpleNamespace(time=i * 0.1, amplitudes=np.zeros(4)), accepted=True,
            detectors={"presence": {"state": "PUSTO", "motion_score": 0.1, "deviation_score": 0.1}}))
        hub.tick()
    messages = [json.loads(q.get_nowait()) for _ in range(q.qsize())]
    assert len(messages) <= CLIENT_QUEUE
    # Zaleglosci zastapione swiezym "init", potem przyrosty bez dziur i duplikatow
    assert messages[0]["type"] == "init"
    last_in_init = messages[0]["frames"][-1][0]
    after = [f[0] for m in messages[1:] for f in m["frames"]]
    assert after == list(range(last_in_init + 1, 201))


def test_cli_parser_keeps_backend_options():
    args = build_parser().parse_args(
        ["monitor", "--port", "/dev/ttyUSB0", "--http-port", "9000", "--no-browser", "--record", "x"])
    assert (args.port, args.http_port, args.no_browser, args.record) == ("/dev/ttyUSB0", 9000, True, "x")
    args = build_parser().parse_args(["simulate", "--speed", "0", "--scenario", "0:pusto,5:ruch"])
    assert (args.speed, args.http_host, args.http_port) == (0.0, "127.0.0.1", 8080)
