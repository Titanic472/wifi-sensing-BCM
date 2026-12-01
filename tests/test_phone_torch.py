"""Serwer latarki telefonu: strona i zdarzenia SSE (prawdziwe gniazdo, localhost)."""

import http.client

import pytest

from visualisations.phone_torch import PhoneTorch


@pytest.fixture
def torch():
    t = PhoneTorch()
    t.start(port=0, host="127.0.0.1")   # wolny port
    yield t
    t.stop()


def _connect(torch, path):
    port = torch._server.server_address[1]
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
    conn.request("GET", path)
    return conn, conn.getresponse()


def _next_data(response):
    while True:
        line = response.fp.readline().decode().strip()
        if line.startswith("data: "):
            return line[len("data: "):]


def test_page_is_served(torch):
    conn, response = _connect(torch, "/")
    assert response.status == 200 and b"EventSource" in response.read()
    conn.close()


def test_events_follow_anybody_here(torch):
    conn, response = _connect(torch, "/events")
    assert response.getheader("Content-Type") == "text/event-stream"
    assert _next_data(response) == "off"        # stan biezacy zaraz po polaczeniu
    torch.anybody_here = True
    assert _next_data(response) == "on"
    torch.anybody_here = True                   # bez zmiany: nic nie wysyla
    torch.anybody_here = False
    assert _next_data(response) == "off"
    conn.close()
