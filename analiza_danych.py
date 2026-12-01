import argparse
import json
import sys
import threading
import time
from collections import deque
from datetime import datetime

import matplotlib.pyplot as plt
import numpy as np
import serial
from matplotlib.animation import FuncAnimation

# Wymuszamy UTF-8 na wyjsciu, zeby polskie znaki nie wywalaly skryptu
# w konsoli Windows (cp1250/cp852).
for _stream in (sys.stdout, sys.stderr):
    try:
        _stream.reconfigure(encoding="utf-8", errors="replace")
    except Exception:
        pass


class WiFiSensingLab:
    """
    Glowna klasa do obslugi laboratorium Wi-Fi Sensing.
    """

    def __init__(self, port="COM4", baudrate=115200):
        """
        Inicjalizacja laboratorium.

        Args:
            port: port COM, do ktorego podlaczone jest ESP32
                  (Windows: 'COM3', Linux: '/dev/ttyUSB0')
            baudrate: predkosc transmisji (musi byc taka sama jak w ESP32)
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

        # Bufor ostatnich pomiarow
        self.csi_buffer = deque(maxlen=1000)

        # Flaga zatrzymania zbierania danych
        self.is_collecting = False

        # Detekcja upadkow
        self.fall_threshold = 3.0  # prog detekcji (do dostrojenia)
        self.baseline_window = deque(maxlen=50)  # okno linii bazowej

        # Statystyki
        self.packets_received = 0   # pakiety CSI
        self.lines_received = 0     # jakiekolwiek linie z portu
        self.first_line_received = False
        self.first_csi_received = False
        self.start_time = time.time()
        self.last_data_time = time.time()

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

                line = raw.decode("utf-8", errors="ignore").strip()
                if not line:
                    continue

                self.last_data_time = time.time()
                self.lines_received += 1

                # Informacja o odebraniu pierwszych jakichkolwiek danych
                if not self.first_line_received:
                    self.first_line_received = True
                    print(f"[OK] Odebrano pierwsza linie z ESP32: {line[:60]}")

                # Parsowanie w zaleznosci od typu linii
                if line.startswith("CSI,"):
                    self._parse_csi_data(line)
                elif line.startswith("RSSI,"):
                    self._parse_rssi_data(line)
                else:
                    # Prawdopodobnie log z ESP32
                    print(f"[ESP32] {line}")

            except serial.SerialException as e:
                print(f"[BLAD] Utracono polaczenie z portem: {e}")
                break
            except Exception as e:
                print(f"[BLAD] Blad odczytu danych: {e}")
                break

        print("Zbieranie danych zatrzymane")

    def _parse_csi_data(self, line):
        """
        Parsowanie danych CSI z linii w formacie: CSI,znacznik_czasu,dane1,dane2,...
        """
        try:
            parts = line.split(",")

            if len(parts) < 3:
                return  # za malo danych

            timestamp = int(parts[1])
            csi_values = [int(x) for x in parts[2:]]

            csi_array = np.array(csi_values)

            # Amplituda = modul liczby zespolonej.
            # Dane CSI przychodza jako [re1, im1, re2, im2, ...]
            amplitudes = []
            for i in range(0, len(csi_values) - 1, 2):
                real = csi_values[i]
                imag = csi_values[i + 1]
                amplitudes.append(np.sqrt(real * real + imag * imag))

            amplitudes = np.array(amplitudes)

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

            # Analiza w czasie rzeczywistym
            self.analyze_fall_detection()

            # Statystyki co 100 pakietow
            if self.packets_received % 100 == 0:
                elapsed = time.time() - self.start_time
                rate = self.packets_received / elapsed
                print(
                    f"[STAT] Odebrano {self.packets_received} pakietow, "
                    f"predkosc: {rate:.1f} pakietow/s"
                )

        except (ValueError, IndexError) as e:
            print(f"[UWAGA] Blad parsowania CSI: {e}, linia: {line[:50]}...")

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

    def analyze_fall_detection(self):
        """
        Prosty algorytm wykrywania upadku na podstawie gwaltownych zmian CSI.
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

    def _save_event_data(self, event_type, data):
        """
        Zapis danych zdarzenia do pliku JSON do pozniejszej analizy.
        """
        filename = f"event_{event_type}_{int(time.time())}.json"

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

        with open(filename, "w", encoding="utf-8") as f:
            json.dump({
                "event_type": event_type,
                "data": serializable_data,
                "saved_at": datetime.now().isoformat(),
            }, f, indent=2)

        print(f"[ZAPIS] Dane zdarzenia zapisano w {filename}")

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


def create_realtime_visualizer(lab):
    """
    Wizualizacja danych CSI w czasie rzeczywistym.
    """
    fig, (ax1, ax2) = plt.subplots(2, 1, figsize=(12, 8))
    fig.suptitle("Laboratorium Wi-Fi Sensing - dane CSI na zywo", fontsize=14)
    colorbar = None

    def update_plots(_):
        """
        Odswiezanie wykresow co 100 ms.
        """
        nonlocal colorbar
        if len(lab.csi_buffer) <= 10:
            return

        recent_data = list(lab.csi_buffer)[-50:]
        timestamps = [d["timestamp"] for d in recent_data]
        amplitudes = [d["mean_amplitude"] for d in recent_data]

        ax1.clear()
        ax1.plot(timestamps, amplitudes, "b-", linewidth=2, label="Amplituda CSI")

        if len(lab.baseline_window) > 0:
            baseline = np.mean(lab.baseline_window)
            ax1.axhline(y=baseline, color="g", linestyle="--", alpha=0.7,
                        label="Linia bazowa")
            ax1.axhline(y=baseline + lab.fall_threshold, color="r",
                        linestyle="--", alpha=0.7, label="Prog upadku")
            ax1.axhline(y=baseline - lab.fall_threshold, color="r",
                        linestyle="--", alpha=0.7)

        ax1.set_ylabel("Amplituda")
        ax1.set_xlabel("Czas ESP32 (ms)")
        ax1.set_title("Amplituda CSI w czasie")
        ax1.legend()
        ax1.grid(True, alpha=0.3)

        csi_matrix = [
            d["amplitudes"]
            for d in recent_data[-20:]
            if len(d["amplitudes"]) > 0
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


# Uruchomienie systemu
if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Monitoring Wi-Fi CSI")
    parser.add_argument("--port", default="COM4", help="Port szeregowy, np. COM3")
    parser.add_argument("--baudrate", type=int, default=115200,
                        help="Predkosc portu (musi zgadzac sie z ESP32)")
    args = parser.parse_args()

    print("=== Laboratorium Wi-Fi Sensing v1.0 ===")
    print("Autor: Aleksiej")
    print("Nacisnij Ctrl+C, aby zatrzymac")
    print()

    lab = None
    try:
        lab = WiFiSensingLab(port=args.port, baudrate=args.baudrate)

        lab.start_monitoring()

        print("Laboratorium uruchomione")
        print("Wykresy otworza sie w osobnym oknie")
        print("System detekcji upadkow jest aktywny")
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