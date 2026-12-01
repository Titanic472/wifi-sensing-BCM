import argparse
import json
import re
import sys
import threading
import time
from collections import deque
from datetime import datetime
from pathlib import Path

import matplotlib.pyplot as plt
import numpy as np
import serial
from matplotlib.animation import FuncAnimation

from dane_csi import Nagrywarka, czas_teraz, parsuj_linie_csi
from wykrywanie_obecnosci import (
    STAN_BEZ_RUCHU,
    STAN_PUSTO,
    STAN_RUCH,
    STANY_OBECNOSCI,
    DetektorObecnosci,
    Kalibracja,
)

# Wymuszamy UTF-8 na wyjsciu, zeby polskie znaki nie wywalaly skryptu
# w konsoli Windows (cp1250/cp852).
for _stream in (sys.stdout, sys.stderr):
    try:
        _stream.reconfigure(encoding="utf-8", errors="replace")
    except Exception:
        pass

# Klawisze w oknie wykresow ustawiajace prawdziwy stan pomieszczenia
# (etykiete zapisywana w nagraniu).
LABEL_KEYS = {
    "0": STAN_PUSTO,
    "1": STAN_RUCH,
    "2": STAN_BEZ_RUCHU,
}


class WiFiSensingLab:
    """
    Glowna klasa do obslugi laboratorium Wi-Fi Sensing.
    """

    def __init__(self, port="COM4", baudrate=115200, events_dir="zdarzenia",
                 calibration_dir="kalibracje", detector=None):
        """
        Inicjalizacja laboratorium.

        Args:
            port: port COM, do ktorego podlaczone jest ESP32
                  (Windows: 'COM3', Linux: '/dev/ttyUSB0')
            baudrate: predkosc transmisji (musi byc taka sama jak w ESP32)
            events_dir: folder na pliki JSON ze zdarzeniami (alarmami)
            calibration_dir: folder na zapisane kalibracje pustego pokoju
            detector: DetektorObecnosci (domyslny, jesli None)
        """
        try:
            self.serial_conn = serial.Serial(port, baudrate, timeout=1)
            print(f"[OK] Polaczono z {port}, predkosc {baudrate}")
        except serial.SerialException as e:
            print(f"[BLAD] Nie udalo sie polaczyc z {port}: {e}")
            print("Sprawdz:")
            print("1. Czy port jest poprawny (Windows: COM3, Linux: /dev/ttyUSB0)")
            print("2. Czy sa zainstalowane sterowniki USB-UART")
            print("3. Czy port nie jest zajety przez inny program (np. monitor portu Arduino)")
            raise

        self.port = port
        self.baudrate = baudrate
        self.events_dir = Path(events_dir)
        self.calibration_dir = Path(calibration_dir)

        # Bufor ostatnich pomiarow
        self.csi_buffer = deque(maxlen=1000)

        # Flaga zatrzymania zbierania danych
        self.is_collecting = False

        # Wykrywanie obecnosci (kalibracja + detekcja w czasie rzeczywistym)
        self.presence = detector if detector is not None else DetektorObecnosci()

        # Nagrywanie surowych danych (None = wylaczone) i biezaca etykieta
        self.recorder = None
        self.current_label = None

        # Jeden lock na "linia z portu -> nagranie -> detektor" oraz na
        # kalibracje/etykiety z okna wykresow. Dzieki temu kolejnosc wpisow
        # w nagraniu jest dokladnie taka, w jakiej widzial je detektor,
        # a odtworzenie nagrania daje te same decyzje.
        self._lock = threading.Lock()

        # Detekcja upadkow - na razie WYLACZONA (analyze_fall_detection
        # nie jest wolana), zostawiona do pozniejszego uzycia.
        self.fall_threshold = 3.0  # prog detekcji (do dostrojenia)
        self.baseline_window = deque(maxlen=50)  # okno linii bazowej

        # Statystyki
        self.packets_received = 0   # pakiety CSI
        self.lines_received = 0     # jakiekolwiek linie z portu
        self.first_line_received = False
        self.first_csi_received = False
        self.last_rssi = None
        self.start_time = time.time()
        self.last_data_time = time.time()

    # ----------------------------------------------------------- nagrywanie

    def start_recording(self, path, note=None, label=STAN_PUSTO):
        """
        Zaczyna zapis wszystkich surowych linii z portu do pliku nagrania.
        """
        metadata = {
            "start": datetime.now().isoformat(),
            "port": self.port,
            "baudrate": self.baudrate,
            "opis": note,
            "detektor": self.presence.parametry(),
            "klawisze_etykiet": LABEL_KEYS,
        }
        with self._lock:
            self.recorder = Nagrywarka(path, metadata, etykieta=label)
            self.current_label = label
        print(f"[NAGRANIE] Zapis do {path} (etykieta poczatkowa: {label})")
        print("[NAGRANIE] Etykiety w oknie wykresow: "
              + ", ".join(f"{k} = {v}" for k, v in LABEL_KEYS.items()))

    def set_label(self, label):
        """
        Ustawia prawdziwy stan pomieszczenia (etykiete) od tej chwili.
        """
        with self._lock:
            self.current_label = label
            if self.recorder is not None:
                self.recorder.ustaw_etykiete(label)
        if self.recorder is None:
            print(f"[ETYKIETA] {label} (nagrywanie wylaczone - nie zostanie zapisana)")
        else:
            print(f"[ETYKIETA {datetime.now().strftime('%H:%M:%S')}] {label}")

    def _mark(self, name, data=None, t=None):
        """Znacznik w nagraniu (wolac pod self._lock)."""
        if self.recorder is not None:
            self.recorder.znacznik(name, data, czas=t)

    # ------------------------------------------------------- zbieranie danych

    def collect_csi_data(self):
        """
        Glowna petla zbierania danych CSI z ESP32.
        Uruchamiana w osobnym watku.
        """
        print("Rozpoczynam zbieranie danych CSI...")

        while self.is_collecting:
            try:
                raw = self.serial_conn.readline()

                if not raw:
                    # Timeout - ostrzegamy, jesli od dawna nic nie przychodzi
                    if time.time() - self.last_data_time > 5:
                        print("[UWAGA] Brak danych z portu od ponad 5 sekund")
                        self.last_data_time = time.time()
                    continue

                t = czas_teraz()
                raw_line = raw.decode("utf-8", errors="replace").rstrip("\r\n")
                line = raw_line.strip()
                if not line:
                    continue

                self.last_data_time = time.time()
                self.lines_received += 1

                # Informacja o odebraniu pierwszych jakichkolwiek danych
                if not self.first_line_received:
                    self.first_line_received = True
                    print(f"[OK] Odebrano pierwsza linie z ESP32: {line[:60]}")

                with self._lock:
                    # Surowa linia trafia do nagrania zanim cokolwiek z nia zrobimy
                    if self.recorder is not None:
                        self.recorder.zapisz_linie(raw_line, t)

                    # Parsowanie w zaleznosci od typu linii
                    if line.startswith("CSI,"):
                        self._parse_csi_data(line, t)
                    elif line.startswith("RSSI,"):
                        self._parse_rssi_data(line)
                    else:
                        # Prawdopodobnie log z ESP32
                        print(f"[ESP32] {line}")

            except serial.SerialException as e:
                if self.is_collecting:
                    print(f"[BLAD] Utracono polaczenie z portem: {e}")
                break
            except Exception as e:
                print(f"[BLAD] Blad odczytu danych: {e}")
                break

        print("Zbieranie danych zatrzymane")

    def _parse_csi_data(self, line, t):
        """
        Parsowanie danych CSI z linii w formacie: CSI,znacznik_czasu,dane1,dane2,...
        """
        try:
            timestamp, csi_array, amplitudes = parsuj_linie_csi(line)
        except (ValueError, IndexError) as e:
            print(f"[UWAGA] Blad parsowania CSI: {e}, linia: {line[:50]}...")
            return

        # Pomijamy zerowe podnosne (ochronne i DC), bo zanizaja srednia
        active = amplitudes[amplitudes > 0]
        mean_amplitude = float(np.mean(active)) if active.size > 0 else 0.0

        data_point = {
            "timestamp": timestamp,
            "csi_raw": csi_array,
            "amplitudes": amplitudes,
            "mean_amplitude": mean_amplitude,
            "received_at": datetime.now(),
        }

        self.csi_buffer.append(data_point)
        self.packets_received += 1

        # Informacja o odebraniu pierwszego pakietu CSI
        if not self.first_csi_received:
            self.first_csi_received = True
            print(
                f"[OK] Odebrano pierwszy pakiet CSI "
                f"(czas ESP32: {timestamp} ms, podnosnych: {len(amplitudes)})"
            )

        # Analiza w czasie rzeczywistym: wykrywanie obecnosci.
        # Detekcja upadkow (analyze_fall_detection) jest na razie wylaczona.
        self._handle_presence_event(self.presence.dodaj_pakiet(amplitudes, czas=t), t)

        # Statystyki co 100 pakietow
        if self.packets_received % 100 == 0:
            elapsed = time.time() - self.start_time
            rate = self.packets_received / elapsed
            print(
                f"[STAT] Odebrano {self.packets_received} pakietow, "
                f"predkosc: {rate:.1f} pakietow/s"
            )

    def _parse_rssi_data(self, line):
        """
        Parsowanie danych RSSI (moc sygnalu). Nie wypisujemy kazdej wartosci,
        zeby nie zalewac konsoli.
        """
        try:
            parts = line.split(",")
            if len(parts) >= 3:
                self.last_rssi = int(parts[2])
        except (ValueError, IndexError):
            pass

    # ---------------------------------------------------- wykrywanie obecnosci

    def _handle_presence_event(self, event, t):
        """
        Reakcja na zdarzenia z detektora obecnosci (wolane pod self._lock).
        """
        if event is None:
            return

        if event["typ"] == "kalibracja_zakonczona":
            k = event["kalibracja"]
            stamp = datetime.now().strftime("%Y%m%d_%H%M%S")
            path = k.zapisz(self.calibration_dir / f"kalibracja_{stamp}.json")
            self._mark("KALIBRACJA_KONIEC", {
                "plik": str(path),
                "prog_ruchu": k.prog_ruchu,
                "prog_odchylenia": k.prog_odchylenia,
                "okno": k.okno,
                "pakiety_na_s": k.pakiety_na_s,
            }, t)
            print(
                f"[KALIBRACJA] Zakonczona: {k.liczba_pakietow} pakietow, "
                f"{k.pakiety_na_s:.1f} pakietow/s, okno {k.okno} pakietow, "
                f"{int(k.maska.sum())} aktywnych podnosnych"
            )
            print(
                f"[KALIBRACJA] Progi: ruch {k.prog_ruchu:.4f}, "
                f"odchylenie {k.prog_odchylenia:.3f}. Zapisano w {path}"
            )
            print("[KALIBRACJA] Wykrywanie obecnosci aktywne")

        elif event["typ"] == "blad_kalibracji":
            self._mark("KALIBRACJA_BLAD", {"opis": event["opis"]}, t)
            print(f"[BLAD KALIBRACJI] {event['opis']}")
            print("Nacisnij 'k' w oknie wykresow, aby sprobowac ponownie")

        elif event["typ"] == "zmiana_stanu":
            self._mark("STAN", {
                "poprzedni": event["poprzedni"],
                "stan": event["stan"],
                "wynik_ruchu": event["wynik_ruchu"],
                "wynik_odchylenia": event["wynik_odchylenia"],
            }, t)
            message = (
                f"{event['poprzedni']} -> {event['stan']} "
                f"(ruch {event['wynik_ruchu']:.2f}x progu, "
                f"odchylenie {event['wynik_odchylenia']:.2f}x progu)"
            )
            if event["poprzedni"] == STAN_PUSTO and event["stan"] in STANY_OBECNOSCI:
                self.send_alert(f"Wykryto obecnosc w pomieszczeniu! {message}")
            else:
                print(f"[OBECNOSC {datetime.now().strftime('%H:%M:%S')}] {message}")

            calibration = self.presence.kalibracja
            window = calibration.okno if calibration is not None else 10
            recent = list(self.csi_buffer)[-window:]
            self._save_event_data(
                f"obecnosc_{event['stan'].lower()}",
                recent,
                extra={
                    "previous_state": event["poprzedni"],
                    "state": event["stan"],
                    "motion_score": event["wynik_ruchu"],
                    "deviation_score": event["wynik_odchylenia"],
                    "label": self.current_label,
                },
            )

    def start_calibration(self):
        """
        (Ponowna) kalibracja na pustym pomieszczeniu.
        """
        with self._lock:
            t = czas_teraz()
            self._mark("KALIBRACJA_START", t=t)
            self.presence.rozpocznij_kalibracje(czas=t)
        print(
            f"[KALIBRACJA] Opusc pomieszczenie! Za "
            f"{self.presence.opoznienie_kalibracji_s:.0f} s rozpocznie sie "
            f"{self.presence.czas_kalibracji_s:.0f}-sekundowy pomiar pustego pokoju"
        )

    def load_calibration(self, path):
        """
        Wczytanie gotowej kalibracji z pliku JSON.
        """
        calibration = Kalibracja.wczytaj(path)
        with self._lock:
            # Cala kalibracja trafia do nagrania, zeby dalo sie je odtworzyc
            self._mark("KALIBRACJA_WCZYTANA", {
                "plik": str(path),
                "kalibracja": calibration.do_slownika(),
            })
            self.presence.ustaw_kalibracje(calibration)
        print(f"[KALIBRACJA] Wczytano {path}")

    # --------------------------------------------------------- detekcja upadkow

    def analyze_fall_detection(self):
        """
        Prosty algorytm wykrywania upadku na podstawie gwaltownych zmian CSI.
        UWAGA: obecnie nie jest wolany (wylaczony na rzecz wykrywania obecnosci).
        """
        if len(self.csi_buffer) < 10:
            return

        recent_data = list(self.csi_buffer)[-10:]
        recent_amplitudes = [d["mean_amplitude"] for d in recent_data]

        if not recent_amplitudes:
            return

        current_amplitude = recent_amplitudes[-1]

        if len(self.baseline_window) > 0:
            baseline = np.mean(self.baseline_window)
            deviation = abs(current_amplitude - baseline)

            # Detekcja upadku: gwaltowna zmiana sygnalu
            if deviation > self.fall_threshold:
                self.send_alert(f"Mozliwy upadek! Odchylenie: {deviation:.2f}")
                self._save_event_data("fall_detected", recent_data)

        # Powolna aktualizacja linii bazowej
        self.baseline_window.append(current_amplitude)

    # ------------------------------------------------------------ zdarzenia

    def send_alert(self, message):
        """
        Wysylanie powiadomienia o zdarzeniu.
        """
        timestamp = datetime.now().strftime("%H:%M:%S")
        print(f"[ALARM {timestamp}] {message}")

        # Tutaj mozna dodac:
        # - wysylanie SMS przez API
        # - powiadomienia push
        # - zapis do pliku logu
        # - wysylanie do bota Telegram

    def _save_event_data(self, event_type, data, extra=None):
        """
        Zapis danych zdarzenia do pliku JSON (w folderze events_dir)
        do pozniejszej analizy.
        """
        self.events_dir.mkdir(parents=True, exist_ok=True)
        # Milisekundy w nazwie, zeby zdarzenia z tej samej sekundy sie nie nadpisywaly
        stamp = datetime.now().strftime("%Y%m%d_%H%M%S_%f")[:-3]
        path = self.events_dir / f"event_{event_type}_{stamp}.json"

        # Tablice numpy zamieniamy na listy, zeby dalo sie zapisac JSON
        serializable_data = []
        for item in data:
            serializable_data.append({
                "timestamp": item["timestamp"],
                "csi_raw": item["csi_raw"].tolist(),
                "amplitudes": item["amplitudes"].tolist(),
                "mean_amplitude": float(item["mean_amplitude"]),
                "received_at": item["received_at"].isoformat(),
            })

        record = {
            "event_type": event_type,
            "saved_at": datetime.now().isoformat(),
        }
        if extra:
            record.update(extra)
        record["data"] = serializable_data

        with open(path, "w", encoding="utf-8") as f:
            json.dump(record, f, indent=2)

        print(f"[ZAPIS] Dane zdarzenia zapisano w {path}")

    # ------------------------------------------------------------- start/stop

    def start_monitoring(self):
        """
        Uruchomienie monitorowania w czasie rzeczywistym.
        """
        print("Uruchamiam monitoring Wi-Fi Sensing...")
        self.is_collecting = True

        collection_thread = threading.Thread(target=self.collect_csi_data)
        collection_thread.daemon = True  # watek konczy sie razem z programem
        collection_thread.start()

        return collection_thread

    def stop_monitoring(self):
        """
        Zatrzymanie monitorowania.
        """
        print("Zatrzymuje monitoring...")
        self.is_collecting = False
        if self.serial_conn and self.serial_conn.is_open:
            self.serial_conn.close()
        if self.recorder is not None:
            self.recorder.zamknij()
            print(f"[NAGRANIE] Zapisano {self.recorder.liczba_linii} wpisow "
                  f"w {self.recorder.sciezka}")


STATE_COLORS = {
    STAN_PUSTO: "tab:green",
    STAN_BEZ_RUCHU: "tab:orange",
    STAN_RUCH: "tab:red",
}


def create_realtime_visualizer(lab):
    """
    Wizualizacja danych CSI w czasie rzeczywistym.
    Klawisze w oknie wykresow:
        k       - ponowna kalibracja
        0, 1, 2 - etykieta prawdziwego stanu (PUSTO, RUCH, BEZ_RUCHU)
    """
    # Domyslnie 'k' w matplotlib przelacza skale logarytmiczna osi X -
    # zabieramy ten klawisz na potrzeby kalibracji.
    plt.rcParams["keymap.xscale"] = [
        key for key in plt.rcParams["keymap.xscale"] if key != "k"
    ]

    fig, (ax1, ax2) = plt.subplots(2, 1, figsize=(12, 8))
    fig.suptitle("Wi-Fi Sensing - wykrywanie obecnosci   "
                 "[k = kalibracja | 0/1/2 = etykieta: pusto/ruch/bez ruchu]",
                 fontsize=12)
    colorbar = None

    def on_key(event):
        if event.key == "k":
            lab.start_calibration()
        elif event.key in LABEL_KEYS:
            lab.set_label(LABEL_KEYS[event.key])

    fig.canvas.mpl_connect("key_press_event", on_key)

    def update_plots(_):
        """
        Odswiezanie wykresow co 100 ms.
        """
        nonlocal colorbar
        detector = lab.presence

        # Informacja o nagrywaniu i etykiecie (doklejana do tytulu)
        if lab.recorder is not None:
            rec_info = f"   |   REC, etykieta: {lab.current_label}"
        else:
            rec_info = ""

        # --- Gorny wykres: cechy obecnosci w jednostkach progu
        ax1.clear()
        progress = detector.postep_kalibracji()
        if progress is not None:
            phase, remaining = progress
            if phase == "czekam":
                title = f"KALIBRACJA: opusc pomieszczenie (start za {remaining:.0f} s)"
            else:
                title = f"KALIBRACJA: pomiar pustego pokoju (zostalo {remaining:.0f} s)"
            ax1.set_title(title + rec_info, color="tab:blue", fontweight="bold")
        elif detector.kalibracja is None:
            ax1.set_title("Brak kalibracji - nacisnij 'k'" + rec_info, color="gray")
        else:
            history = list(detector.historia)
            if history:
                t_end = history[-1][0]
                t = [h[0] - t_end for h in history]
                ax1.plot(t, [h[1] for h in history], color="tab:red",
                         linewidth=2, label="Ruch")
                ax1.plot(t, [h[2] for h in history], color="tab:orange",
                         linewidth=2, label="Odchylenie od pustego pokoju")
            ax1.axhline(y=1.0, color="k", linestyle="--", alpha=0.7, label="Prog")
            ax1.set_ylim(bottom=0)
            ax1.set_xlabel("Czas (s, 0 = teraz)")
            ax1.set_ylabel("Wartosc / prog")
            ax1.legend(loc="upper left")
            ax1.set_title(f"Stan: {detector.stan}" + rec_info,
                          color=STATE_COLORS.get(detector.stan, "black"),
                          fontweight="bold")
        ax1.grid(True, alpha=0.3)

        # --- Dolny wykres: spektrogram amplitud
        if len(lab.csi_buffer) <= 10:
            return
        recent_data = list(lab.csi_buffer)[-20:]
        # Bierzemy tylko pakiety o dlugosci ostatniego, zeby imshow sie nie wysypal
        length = len(recent_data[-1]["amplitudes"])
        csi_matrix = [
            d["amplitudes"]
            for d in recent_data
            if len(d["amplitudes"]) == length and length > 0
        ]
        ax2.clear()
        if csi_matrix:
            image = ax2.imshow(
                np.array(csi_matrix).T,
                aspect="auto",
                cmap="viridis",
                interpolation="nearest",
            )
            if colorbar is None:
                colorbar = fig.colorbar(image, ax=ax2)
                colorbar.set_label("Amplituda")
            else:
                colorbar.update_normal(image)
            ax2.set_ylabel("Podnosna")
            ax2.set_xlabel("Czas (probki)")
            ax2.set_title("Spektrogram CSI (amplituda na podnosna)")

        fig.tight_layout()

    animation = FuncAnimation(fig, update_plots, interval=100,
                              cache_frame_data=False)
    plt.show()
    return animation


def recording_path(directory, name):
    """nagrania/<nazwa>_<data_czas>.tsv (nazwa oczyszczona ze znakow specjalnych)."""
    safe = re.sub(r"[^A-Za-z0-9_-]+", "_", name).strip("_") or "nagranie"
    stamp = datetime.now().strftime("%Y%m%d_%H%M%S")
    return Path(directory) / f"{safe}_{stamp}.tsv"


# Uruchomienie systemu
if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Monitoring Wi-Fi CSI - wykrywanie obecnosci")
    parser.add_argument("--port", default="COM4", help="Port szeregowy, np. COM3")
    parser.add_argument("--baudrate", type=int, default=115200,
                        help="Predkosc portu (musi zgadzac sie z ESP32)")
    parser.add_argument("--events-dir", default="zdarzenia",
                        help="Folder na pliki JSON ze zdarzeniami (alarmami)")
    parser.add_argument("--calibration-dir", default="kalibracje",
                        help="Folder, do ktorego zapisywane sa kalibracje")
    parser.add_argument("--load-calibration", default=None,
                        help="Wczytaj kalibracje z pliku JSON zamiast kalibrowac od nowa")
    parser.add_argument("--calib-seconds", type=float, default=30.0,
                        help="Czas pomiaru pustego pokoju (s)")
    parser.add_argument("--calib-delay", type=float, default=10.0,
                        help="Czas na wyjscie z pokoju przed kalibracja (s)")
    parser.add_argument("--window", type=float, default=1.0,
                        help="Dlugosc okna analizy (s)")
    parser.add_argument("--margin", type=float, default=1.5,
                        help="Mnoznik progow ponad poziom szumu pustego pokoju")
    parser.add_argument("--confirmations", type=int, default=3,
                        help="Ile ocen z rzedu potrzeba do zmiany stanu")
    parser.add_argument("--record", nargs="?", const="nagranie", default=None,
                        metavar="NAZWA",
                        help="Nagrywaj wszystkie surowe linie z odbiornika do "
                             "<recordings-dir>/<NAZWA>_<data>.tsv")
    parser.add_argument("--recordings-dir", default="nagrania",
                        help="Folder na nagrania")
    parser.add_argument("--label", default=STAN_PUSTO,
                        choices=list(LABEL_KEYS.values()),
                        help="Poczatkowa etykieta nagrania (prawdziwy stan pokoju)")
    parser.add_argument("--note", default=None,
                        help="Opis scenariusza zapisywany w nagraniu, "
                             "np. 'zaklocenia: 2 dodatkowe ESP32'")
    args = parser.parse_args()

    print("=== Laboratorium Wi-Fi Sensing v1.2 ===")
    print("Autor: Aleksiej")
    print("Nacisnij Ctrl+C, aby zatrzymac")
    print()

    lab = None
    try:
        detector = DetektorObecnosci(
            czas_kalibracji_s=args.calib_seconds,
            opoznienie_kalibracji_s=args.calib_delay,
            okno_s=args.window,
            margines=args.margin,
            potwierdzenia=args.confirmations,
        )
        lab = WiFiSensingLab(
            port=args.port,
            baudrate=args.baudrate,
            events_dir=args.events_dir,
            calibration_dir=args.calibration_dir,
            detector=detector,
        )

        # Nagrywanie startuje przed kalibracja, zeby kalibracja tez byla w pliku
        if args.record is not None:
            lab.start_recording(recording_path(args.recordings_dir, args.record),
                                note=args.note, label=args.label)

        if args.load_calibration:
            lab.load_calibration(args.load_calibration)
        else:
            lab.start_calibration()

        lab.start_monitoring()

        print("Laboratorium uruchomione")
        print("Wykresy otworza sie w osobnym oknie ('k' = ponowna kalibracja)")
        print("Wykrywanie obecnosci jest aktywne (detekcja upadkow wylaczona)")
        print()

        create_realtime_visualizer(lab)

    except KeyboardInterrupt:
        pass
    except Exception as e:
        print(f"[BLAD KRYTYCZNY] {e}")

    finally:
        if lab is not None:
            lab.stop_monitoring()
        print("Laboratorium zatrzymane. Do widzenia!")
