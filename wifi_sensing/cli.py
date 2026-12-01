"""
Linia polecen: python -m wifi_sensing <polecenie> ...

Polecenia sa rejestrowane z listy COMMANDS: kazda pozycja to funkcja
register(subparsers), ktora dodaje swoj parser i ustawia
parser.set_defaults(func=uruchom), gdzie uruchom(args) -> kod wyjscia.
Nowe polecenie (np. evaluate) = modul z funkcja register + wpis w COMMANDS.
"""

from __future__ import annotations

import argparse
import sys

from .config import LABEL_VALUES, Config, ConfigError, load_config, set_path
from .evaluation.commands import register_evaluate, register_experiment
from .simulator import parse_scenario

# Opcja -> klucz konfiguracji (None z argparse = nie nadpisuj)
COMMON_OVERRIDES = {
    "events_dir": "output.events_dir",
    "calibration_dir": "output.calibration_dir",
    "recordings_dir": "output.recordings_dir",
    "load_calibration": "calibration.load",
    "calib_seconds": "calibration.duration_s",
    "calib_delay": "calibration.delay_s",
    "window": "detectors.presence.window_s",
    "margin": "detectors.presence.margin",
    "confirmations": "detectors.presence.confirmations",
    "label": "recording.label",
    "note": "recording.note",
}
SERIAL_OVERRIDES = {
    "port": "serial.port",
    "baudrate": "serial.baudrate",
}
DEFAULT_TORCH_PORT = 8765

SIMULATOR_OVERRIDES = {
    "seed": "simulator.seed",
    "rate": "simulator.packets_per_s",
    "speed": "simulator.speed",
}


def force_utf8():
    """UTF-8 na wyjsciu, zeby polskie znaki nie wywalaly konsoli Windows."""
    for stream in (sys.stdout, sys.stderr):
        try:
            stream.reconfigure(encoding="utf-8", errors="replace")
        except Exception:  # noqa: BLE001
            pass


# ---------------------------------------------------------------- opcje

def add_common_arguments(parser):
    """Opcje wspolne dla monitor i simulate."""
    d = Config()
    presence = d.detectors.params["presence"]
    parser.add_argument("--config", default=None, metavar="PLIK",
                        help="Plik TOML z ustawieniami (nadpisuje configs/default.toml)")
    parser.add_argument("--events-dir", default=None,
                        help=f"Folder na pliki JSON ze zdarzeniami (domyslnie {d.output.events_dir})")
    parser.add_argument("--calibration-dir", default=None,
                        help="Folder, do ktorego zapisywane sa kalibracje "
                             f"(domyslnie {d.output.calibration_dir})")
    parser.add_argument("--load-calibration", default=None, metavar="PLIK",
                        help="Wczytaj kalibracje z pliku JSON zamiast kalibrowac od nowa")
    parser.add_argument("--calib-seconds", type=float, default=None,
                        help=f"Czas pomiaru pustego pokoju w s (domyslnie {d.calibration.duration_s:g})")
    parser.add_argument("--calib-delay", type=float, default=None,
                        help="Czas na wyjscie z pokoju przed kalibracja w s "
                             f"(domyslnie {d.calibration.delay_s:g})")
    parser.add_argument("--window", type=float, default=None,
                        help=f"Dlugosc okna analizy w s (domyslnie {presence['window_s']:g})")
    parser.add_argument("--margin", type=float, default=None,
                        help="Mnoznik progow ponad poziom szumu pustego pokoju "
                             f"(domyslnie {presence['margin']:g})")
    parser.add_argument("--confirmations", type=int, default=None,
                        help="Ile ocen z rzedu potrzeba do zmiany stanu "
                             f"(domyslnie {presence['confirmations']})")
    parser.add_argument("--record", nargs="?", const="nagranie", default=None, metavar="NAZWA",
                        help="Nagrywaj wszystkie surowe linie do <recordings-dir>/<NAZWA>_<data>.tsv")
    parser.add_argument("--recordings-dir", default=None,
                        help=f"Folder na nagrania (domyslnie {d.output.recordings_dir})")
    parser.add_argument("--label", default=None, choices=list(LABEL_VALUES),
                        help="Poczatkowa etykieta nagrania (prawdziwy stan pokoju, "
                             f"domyslnie {d.recording.label})")
    parser.add_argument("--note", default=None,
                        help="Opis scenariusza zapisywany w nagraniu, "
                             "np. 'zaklocenia: 2 dodatkowe ESP32'")
    parser.add_argument("--no-gui", action="store_true",
                        help="Bez okna wykresow (tylko konsola)")
    parser.add_argument("--torch", nargs="?", type=int, const=DEFAULT_TORCH_PORT, default=None,
                        metavar="PORT",
                        help="Latarka telefonu wlaczona tylko przy obecnosci: serwer strony "
                             "visualisations/torch.html na porcie PORT "
                             f"(domyslnie {DEFAULT_TORCH_PORT})")
    parser.add_argument("--duration", type=float, default=None, metavar="S",
                        help="Zakoncz po tylu sekundach: monitor - czas rzeczywisty, tylko "
                             "z --no-gui; simulate - czas symulacji (domyslnie: do Ctrl+C "
                             "albo zamkniecia okna)")


def add_serial_arguments(parser):
    parser.add_argument("--port", default=None,
                        help="Port szeregowy odbiornika, np. COM3, /dev/ttyUSB0, "
                             "/dev/cu.SLAB_USBtoUART")
    parser.add_argument("--baudrate", type=int, default=None,
                        help=f"Predkosc portu, musi zgadzac sie z ESP32 "
                             f"(domyslnie {Config().serial.baudrate})")


def add_simulator_arguments(parser):
    d = Config().simulator
    parser.add_argument("--seed", type=int, default=None,
                        help=f"Ziarno generatora (domyslnie {d.seed})")
    parser.add_argument("--rate", type=float, default=None,
                        help=f"Pakiety na sekunde (domyslnie {d.packets_per_s:g})")
    parser.add_argument("--speed", type=float, default=None,
                        help="Tempo: 1 = czas rzeczywisty, 5 = piec razy szybciej, "
                             f"0 = bez czekania (domyslnie {d.speed:g})")
    parser.add_argument("--scenario", default=None, metavar="CZAS:STAN,...",
                        help="Scenariusz, np. '0:pusto,45:ruch,60:bez_ruchu,85:pusto' "
                             "(stan: pusto/ruch/bez_ruchu albo 0/1/2)")
    parser.add_argument("--no-extras", action="store_true",
                        help="Bez linii RSSI/logow/uszkodzonych pakietow")
    parser.add_argument("--no-auto-labels", action="store_true",
                        help="Nie wpisuj etykiet ze scenariusza (tylko klawisze 0/1/2)")


def config_from_args(args, mapping):
    """Konfiguracja z plikow + nadpisania z opcji."""
    overrides = {path: getattr(args, dest, None) for dest, path in mapping.items()}
    cfg = load_config(getattr(args, "config", None), overrides)
    if getattr(args, "record", None) is not None:
        cfg.recording.enabled = True
        cfg.recording.name = args.record
    return cfg


# ------------------------------------------------------------- polecenia

def _banner(title):
    print(f"=== {title} ===")
    print("Nacisnij Ctrl+C, aby zatrzymac")
    print()


def run_monitor_command(args):
    from .app import run_monitor
    from .sources import SerialSource, SourceError, list_serial_ports

    try:
        cfg = config_from_args(args, {**COMMON_OVERRIDES, **SERIAL_OVERRIDES})
    except ConfigError as e:
        print(f"[BLAD] Konfiguracja: {e}")
        return 2
    _banner("Laboratorium Wi-Fi Sensing v2")
    if not cfg.serial.port:
        print("[BLAD] Podaj port odbiornika: --port <PORT> (albo [serial] port w pliku --config)")
        ports = list_serial_ports()
        if ports:
            print("Dostepne porty:")
            for device, description in ports:
                print(f"  {device}  {description}")
        else:
            print("Nie znaleziono portow szeregowych (python -m serial.tools.list_ports -v)")
        return 2
    try:
        source = SerialSource(cfg.serial.port, cfg.serial.baudrate)
    except SourceError as e:
        print(e)
        return 1
    return run_monitor(cfg, source, gui=not args.no_gui, duration_s=args.duration,
                       torch_port=args.torch)


def run_simulate_command(args):
    from .app import run_monitor
    from .sources import SimulatorSource

    try:
        cfg = config_from_args(args, {**COMMON_OVERRIDES, **SIMULATOR_OVERRIDES})
        if args.scenario:
            set_path(cfg, "simulator.scenario", [list(s) for s in parse_scenario(args.scenario)])
        if args.no_extras:
            cfg.simulator.extras = False
        if args.no_auto_labels:
            cfg.simulator.labels = False
        sim = cfg.simulator
        source = SimulatorSource(sim.scenario, seed=sim.seed, packets_per_s=sim.packets_per_s,
                                 extras=sim.extras, labels=sim.labels, speed=sim.speed,
                                 duration_s=args.duration)
    except (ConfigError, ValueError) as e:
        print(f"[BLAD] Konfiguracja: {e}")
        return 2
    _banner("Wi-Fi Sensing - symulator (bez sprzetu)")
    print("Scenariusz: " + ", ".join(f"{s:g} s {state}" for s, state in source.scenario))
    print(f"Tempo: {sim.packets_per_s:g} pakietow/s, predkosc x{sim.speed:g}, ziarno {sim.seed}")
    # Zrodlo konczy sie samo po --duration sekundach czasu symulacji
    return run_monitor(cfg, source, gui=not args.no_gui, duration_s=None,
                       torch_port=args.torch)


def register_monitor(subparsers):
    p = subparsers.add_parser(
        "monitor", help="Monitoring na zywo z odbiornika ESP32",
        description="Monitoring Wi-Fi CSI na zywo - wykrywanie obecnosci")
    add_serial_arguments(p)
    add_common_arguments(p)
    p.set_defaults(func=run_monitor_command)
    return p


def register_simulate(subparsers):
    p = subparsers.add_parser(
        "simulate", help="Monitoring na danych z symulatora (demo bez sprzetu)",
        description="Monitoring na syntetycznym CSI - ta sama sciezka co na zywo, "
                    "bez sprzetu. Etykiety ze scenariusza sa wpisywane automatycznie.")
    add_simulator_arguments(p)
    add_common_arguments(p)
    p.set_defaults(func=run_simulate_command)
    return p


# Rejestr polecen; kolejne fazy dopisuja tu swoje funkcje register
COMMANDS = [register_monitor, register_simulate, register_evaluate, register_experiment]


def build_parser(prog=None):
    parser = argparse.ArgumentParser(
        prog=prog or "python -m wifi_sensing",
        description="Wi-Fi Sensing: wykrywanie obecnosci na podstawie CSI z ESP32")
    subparsers = parser.add_subparsers(dest="command", metavar="POLECENIE")
    for register in COMMANDS:
        register(subparsers)
    return parser


def main(argv=None, prog=None):
    force_utf8()
    parser = build_parser(prog)
    args = parser.parse_args(argv)
    if not hasattr(args, "func"):
        parser.print_help()
        return 2
    return args.func(args)
