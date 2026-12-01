"""
Linia polecen panelu webowego: python -m frontend <monitor | simulate> ...

Opcje sa te same co w `python -m wifi_sensing monitor/simulate` (parser
skladany z helperow backendu), plus --http-host, --http-port, --no-browser
oraz --torch-port i --no-torch (latarka telefonu z phone_torch.py).
Backend jest uzywany jako biblioteka; okno matplotlib sie nie otwiera.
"""

from __future__ import annotations

import argparse
import threading
import webbrowser

from wifi_sensing.app import Monitor, recording_path
from wifi_sensing.cli import (
    COMMON_OVERRIDES,
    SERIAL_OVERRIDES,
    SIMULATOR_OVERRIDES,
    add_common_arguments,
    add_serial_arguments,
    add_simulator_arguments,
    config_from_args,
    force_utf8,
)
from wifi_sensing.config import ConfigError, set_path
from wifi_sensing.simulator import parse_scenario

from .bridge import Bridge
from .server import PanelServer
from .torch_sync import TorchSync

TORCH_PORT = 8765


def add_http_arguments(parser):
    parser.add_argument("--http-host", default="127.0.0.1",
                        help="Adres serwera panelu (domyslnie 127.0.0.1; 0.0.0.0 = widoczny w sieci)")
    parser.add_argument("--http-port", type=int, default=8080,
                        help="Port serwera panelu (domyslnie 8080)")
    parser.add_argument("--no-browser", action="store_true",
                        help="Nie otwieraj przegladarki automatycznie (to samo robi --no-gui)")


def add_torch_arguments(parser):
    parser.add_argument("--torch-port", type=int, default=TORCH_PORT,
                        help=f"Port strony latarki dla telefonu (domyslnie {TORCH_PORT})")
    parser.add_argument("--no-torch", action="store_true",
                        help="Nie uruchamiaj latarki telefonu")


def start_torch(port, host, log=print):
    """Serwer latarki (phone_torch.py) w tle albo None, gdy sie nie da."""
    from phone_torch import PhoneTorch

    torch = PhoneTorch()
    try:
        torch.start(port=port, host=host)
    except OSError as e:
        log(f"[UWAGA] Latarka nie wystartowala na {host}:{port}: {e} "
            "(inny port: --torch-port, bez latarki: --no-torch)")
        return None
    return torch


def run_panel(cfg, source, *, host="127.0.0.1", port=8080, open_browser=True,
              duration_s=None, torch_port=TORCH_PORT, log=print):
    """
    Monitor (watek przetwarzania) + most + serwer panelu. Zwraca kod wyjscia.
    Przebieg jak wifi_sensing.app.run_monitor, tylko zamiast matplotlib jest panel.
    duration_s: czas rzeczywisty do konca (monitor); None = do Ctrl+C.
    torch_port: port latarki telefonu (swieci przy obecnosci); None = bez latarki.
    """
    monitor = Monitor(cfg, source, log=log, keep_snapshots=True)
    bridge = Bridge(monitor.pipeline, is_running=lambda: monitor.running,
                    source_id=getattr(source, "source_id", "") or "")
    monitor.pipeline.add_observer(bridge.observe)
    monitor.pipeline.bus.subscribe(bridge.on_event)
    try:
        server = PanelServer(bridge, monitor.pipeline, host=host, port=port)
    except OSError as e:
        log(f"[BLAD] Nie mozna uruchomic panelu na {host}:{port}: {e}")
        log("Wybierz inny port opcja --http-port")
        source.close()
        return 1

    torch = None if torch_port is None else start_torch(torch_port, host, log)
    if torch is not None:
        monitor.pipeline.add_observer(TorchSync(torch, log=log).observe)

    try:
        # Nagrywanie startuje przed kalibracja, zeby kalibracja tez byla w pliku
        if cfg.recording.enabled:
            monitor.start_recording(recording_path(cfg.output.recordings_dir, cfg.recording.name),
                                    note=cfg.recording.note, label=cfg.recording.label)
        if cfg.calibration.load:
            try:
                monitor.load_calibration(cfg.calibration.load)
            except (OSError, ValueError) as e:
                log(f"[BLAD] Nie udalo sie wczytac kalibracji {cfg.calibration.load}: {e}")
                return 1
        else:
            monitor.start_calibration()

        server.start()
        log(f"[PANEL] Panel dziala pod adresem {server.url}  (Ctrl+C konczy)")
        log("[PANEL] Klawisze w panelu: K = kalibracja, 0/1/2 = etykieta pusto/ruch/bez ruchu")
        if torch is not None:
            log(f"[LATARKA] Telefon przez USB: adb reverse tcp:{torch_port} tcp:{torch_port}, "
                f"potem http://localhost:{torch_port} w Chrome i Start")
        log("")
        monitor.start()
        if open_browser:
            webbrowser.open(server.url)
        monitor.wait(duration_s)
        if not monitor.running and duration_s is None:
            log("[PANEL] Zrodlo danych zakonczylo sie; panel pokazuje ostatni stan. Ctrl+C konczy.")
            threading.Event().wait()
    except KeyboardInterrupt:
        pass
    finally:
        monitor.stop()
        if torch is not None:
            torch.anybody_here = False
            torch.stop()
        server.stop()
        log("Panel zatrzymany. Do widzenia!")
    return 0 if monitor._error is None else 1


def _banner(title):
    print(f"=== {title} ===")
    print("Nacisnij Ctrl+C, aby zatrzymac")
    print()


def run_monitor_command(args):
    from wifi_sensing.sources import SerialSource, SourceError, list_serial_ports

    try:
        cfg = config_from_args(args, {**COMMON_OVERRIDES, **SERIAL_OVERRIDES})
    except ConfigError as e:
        print(f"[BLAD] Konfiguracja: {e}")
        return 2
    _banner("Wi-Fi Sensing - panel webowy")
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
    return run_panel(cfg, source, host=args.http_host, port=args.http_port,
                     open_browser=not (args.no_browser or args.no_gui),
                     duration_s=args.duration, torch_port=_torch_port(args))


def run_simulate_command(args):
    from wifi_sensing.sources import SimulatorSource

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
    _banner("Wi-Fi Sensing - panel webowy (symulator, bez sprzetu)")
    print("Scenariusz: " + ", ".join(f"{s:g} s {state}" for s, state in source.scenario))
    print(f"Tempo: {sim.packets_per_s:g} pakietow/s, predkosc x{sim.speed:g}, ziarno {sim.seed}")
    # Zrodlo konczy sie samo po --duration sekundach czasu symulacji
    return run_panel(cfg, source, host=args.http_host, port=args.http_port,
                     open_browser=not (args.no_browser or args.no_gui), duration_s=None,
                     torch_port=_torch_port(args))


def _torch_port(args):
    return None if args.no_torch else args.torch_port


def build_parser(prog=None):
    parser = argparse.ArgumentParser(
        prog=prog or "python -m frontend",
        description="Wi-Fi Sensing: panel webowy (liquid glass) do monitoringu na zywo")
    subparsers = parser.add_subparsers(dest="command", metavar="POLECENIE")

    p = subparsers.add_parser("monitor", help="Panel na zywo z odbiornika ESP32",
                              description="Monitoring Wi-Fi CSI na zywo w przegladarce")
    add_serial_arguments(p)
    add_common_arguments(p)
    add_http_arguments(p)
    add_torch_arguments(p)
    p.set_defaults(func=run_monitor_command)

    p = subparsers.add_parser("simulate", help="Panel na danych z symulatora (bez sprzetu)",
                              description="Panel na syntetycznym CSI - ta sama sciezka co na zywo")
    add_simulator_arguments(p)
    add_common_arguments(p)
    add_http_arguments(p)
    add_torch_arguments(p)
    p.set_defaults(func=run_simulate_command)
    return parser


def main(argv=None, prog=None):
    force_utf8()
    parser = build_parser(prog)
    args = parser.parse_args(argv)
    if not hasattr(args, "func"):
        parser.print_help()
        return 2
    return args.func(args)
