"""
Udawany modul `serial` (pyserial) do testow bez sprzetu.

Jeden, trwaly modul (MODULE) jest wstawiany do sys.modules["serial"], a to,
co zwraca readline(), zalezy od ustawionej fabryki strumienia:

    import fake_serial
    fake_serial.install()
    fake_serial.set_stream_factory(lambda: SyntheticLineStream(gen), packets_per_s=10)

Strumien ma metode next_line() -> str i atrybut _queue (linie dodatkowe,
oddawane bez opoznienia). readline() oddaje pakiety glowne w tempie
packets_per_s (czas rzeczywisty).
"""

import sys
import time
import types


class SerialException(Exception):
    pass


_config = {"factory": None, "packets_per_s": 10.0}


class FakeSerial:
    """Port udajacy ESP32: oddaje linie ze strumienia w tempie packets_per_s."""

    def __init__(self, port, baudrate=115200, timeout=1, **kwargs):
        if _config["factory"] is None:
            raise SerialException("fake_serial: nie ustawiono strumienia")
        self.port = port
        self.baudrate = baudrate
        self.is_open = True
        self._stream = _config["factory"]()
        self._period = 1.0 / _config["packets_per_s"]
        self._deadline = None

    def readline(self):
        if not self.is_open:
            raise SerialException("port zamkniety")
        queued = len(self._stream._queue) > 0  # linie dodatkowe: bez opoznienia
        line = self._stream.next_line()
        if not queued:
            now = time.monotonic()
            if self._deadline is None:
                self._deadline = now
            else:
                self._deadline += self._period
                delay = self._deadline - now
                if delay > 0:
                    time.sleep(delay)
                elif delay < -1.0:
                    self._deadline = now  # nie doganiaj bez konca
        return (line + "\r\n").encode()

    def close(self):
        self.is_open = False


MODULE = types.ModuleType("serial")
MODULE.Serial = FakeSerial
MODULE.SerialException = SerialException


def install():
    """Wstawia udawany modul jako `serial` (idempotentne)."""
    sys.modules["serial"] = MODULE
    return MODULE


def set_stream_factory(factory, packets_per_s=10.0):
    """factory() -> obiekt z next_line(), wolane przy kazdym otwarciu portu."""
    _config["factory"] = factory
    _config["packets_per_s"] = packets_per_s
