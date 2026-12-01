"""Testy formatow: linie CSI i plik nagrania."""

import math

import pytest

import adapters


def test_parse_csi_line_basic():
    ms, raw, amp = adapters.parse_csi_line("CSI,1234,3,4,0,0,-5,12")
    assert ms == 1234
    assert raw == [3, 4, 0, 0, -5, 12]
    assert amp == pytest.approx([5.0, 0.0, 13.0])


def test_parse_csi_line_full_packet():
    values = [(i % 21) - 10 for i in range(128)]
    ms, raw, amp = adapters.parse_csi_line("CSI,99," + ",".join(map(str, values)))
    assert raw == values
    assert len(amp) == 64
    assert amp[0] == pytest.approx(math.hypot(values[0], values[1]))


def test_parse_csi_line_odd_number_of_values_drops_last():
    _, raw, amp = adapters.parse_csi_line("CSI,1,3,4,7")
    assert raw == [3, 4, 7]
    assert amp == pytest.approx([5.0])


@pytest.mark.parametrize("line", [
    "",
    "CSI",
    "CSI,1234",                # za krotka
    "RSSI,1234,-40",           # inny typ linii
    "12,-4,7,3",               # ucieta pierwsza linia z portu
    "CSI,abc,1,2",             # zly znacznik czasu
    "CSI,1,2,x3,4",            # smiec w wartosciach
    "CSI,1,",                  # pusta wartosc
])
def test_parse_csi_line_rejects_bad_lines(line):
    with pytest.raises(ValueError):
        adapters.parse_csi_line(line)


def test_recording_round_trip(tmp_path):
    path = tmp_path / "sub" / "r.tsv"
    w = adapters.RecordingWriter(path, {"opis": "zażółć", "x": 1}, label=adapters.STATE_EMPTY)
    w.write_raw("CSI,1,2,3", 100.5)
    w.write_raw("RSSI,1,-40", 100.6)
    w.set_label(adapters.STATE_MOTION, 101.0)
    w.mark("KALIBRACJA_START", None, 102.0)
    w.mark("STAN", {"poprzedni": "PUSTO", "stan": "OBECNOSC_RUCH", "wynik_ruchu": 1.5}, 103.25)
    w.close()
    w.write_raw("po zamknieciu", 104.0)  # ignorowane
    assert w.lines_written == 6  # etykieta poczatkowa liczy sie

    meta, entries = adapters.read_recording(path)
    assert meta == {"opis": "zażółć", "x": 1}
    assert entries[0][1:] == (adapters.KIND_LABEL, adapters.STATE_EMPTY)
    assert entries[1:] == [
        (100.5, adapters.KIND_RAW, "CSI,1,2,3"),
        (100.6, adapters.KIND_RAW, "RSSI,1,-40"),
        (101.0, adapters.KIND_LABEL, adapters.STATE_MOTION),
        (102.0, adapters.KIND_MARK, "KALIBRACJA_START"),
        (103.25, adapters.KIND_MARK,
         '{}'.format('STAN {"poprzedni": "PUSTO", "stan": "OBECNOSC_RUCH", "wynik_ruchu": 1.5}')),
    ]
    name, data = adapters.split_mark(entries[-1][2])
    assert name == "STAN" and data["stan"] == "OBECNOSC_RUCH"
    assert adapters.split_mark("KALIBRACJA_START") == ("KALIBRACJA_START", None)


def test_recording_header_and_time_format(tmp_path):
    path = tmp_path / "r.tsv"
    w = adapters.RecordingWriter(path, {}, label=None)
    w.write_raw("CSI,1,2,3", 1733059200.123456)
    w.close()
    lines = path.read_text(encoding="utf-8").splitlines()
    assert lines[0] == "# WIFI-CSI-NAGRANIE v1"
    assert lines[1] == "# {}"
    assert lines[2] == "1733059200.123456\tRAW\tCSI,1,2,3"


def test_recording_sanitises_tabs_and_newlines(tmp_path):
    path = tmp_path / "r.tsv"
    w = adapters.RecordingWriter(path, {})
    w.write_raw("a\tb\r\nc\nd", 1.0)
    w.close()
    _, entries = adapters.read_recording(path)
    assert entries == [(1.0, adapters.KIND_RAW, "a b  c d")]


def test_recording_reader_skips_damaged_lines(tmp_path):
    path = tmp_path / "r.tsv"
    path.write_text(
        "# WIFI-CSI-NAGRANIE v1\n# {\"a\": 1}\n\n"
        "1.000000\tRAW\tCSI,1,2,3\n"
        "uszkodzona linia bez tabulatorow\n"
        "abc\tRAW\tzly czas\n"
        "# {niepoprawny json\n"
        "2.000000\tLABEL\tPUSTO\n", encoding="utf-8")
    meta, entries = adapters.read_recording(path)
    assert meta == {"a": 1}
    assert entries == [(1.0, "RAW", "CSI,1,2,3"), (2.0, "LABEL", "PUSTO")]


def test_recording_reader_rejects_foreign_file(tmp_path):
    path = tmp_path / "x.tsv"
    path.write_text("czas\ttyp\ttresc\n", encoding="utf-8")
    with pytest.raises(ValueError):
        adapters.read_recording(path)


def test_now_is_rounded_to_microseconds():
    t = adapters.now()
    assert round(t, 6) == t
