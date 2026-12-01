import serial
import numpy as np
import matplotlib.pyplot as plt
from collections import deque
import threading
import time
import json
from datetime import datetime
from scipy import signal
from sklearn.preprocessing import StandardScaler

class WiFiSensingLab:
    """
    Главный класс для управления Wi-Fi Sensing лабораторией
    """
    def __init__(self, port='/dev/ttyUSB0', baudrate=115200):
        """
        Инициализация лаборатории

        Args:
            port: COM-порт для подключения ESP32 (Windows: 'COM3', Linux: '/dev/ttyUSB0')
            baudrate: Скорость передачи данных (должна совпадать с ESP32)
        """
        try:
            self.serial_conn = serial.Serial(port, baudrate, timeout=1)
            print(f"✅ Подключился к {port} со скоростью {baudrate}")
        except serial.SerialException as e:
            print(f"❌ Ошибка подключения к {port}: {e}")
            print("Проверьте:")
            print("1. Правильность порта (Windows: COM3, Linux: /dev/ttyUSB0)")
            print("2. Установлены ли драйверы USB-UART")
            print("3. Не занят ли порт другой программой")
            raise

        # Буфер для хранения последних измерений
        self.csi_buffer = deque(maxlen=1000)  

        # Флаг для остановки сбора данных
        self.is_collecting = False

        # Для детекции падений
        self.fall_threshold = 3.0  # Порог детекции (настраивается)
        self.baseline_window = deque(maxlen=50)  # Окно для базовой линии

        # Статистика
        self.packets_received = 0
        self.start_time = time.time()

    def collect_csi_data(self):
        """
        Основной цикл сбора CSI данных с ESP32
        Запускается в отдельном потоке
        """
        print("🚀 Начинаем сбор CSI данных...")

        while self.is_collecting:
            try:
                # Читаем строку из Serial порта
                line = self.serial_conn.readline().decode('utf-8').strip()

                if not line:
                    continue

                # Парсим данные в зависимости от типа
                if line.startswith('CSI,'):
                    self._parse_csi_data(line)
                elif line.startswith('RSSI,'):
                    self._parse_rssi_data(line)
                else:
                    # Это может быть лог сообщение от ESP32
                    print(f"📝 ESP32: {line}")

            except UnicodeDecodeError:
                # Иногда приходят поврежденные байты — просто игнорируем
                continue
            except Exception as e:
                print(f"❌ Ошибка чтения данных: {e}")
                break

        print("⛔ Сбор данных остановлен")

    def _parse_csi_data(self, line):
        """
        Парсинг CSI данных из строки формата: CSI,timestamp,data1,data2,...
        """
        try:
            # Разбиваем строку по запятым
            parts = line.split(',')

            if len(parts) < 3:
                return  # Недостаточно данных

            timestamp = int(parts[1])
            csi_values = [int(x) for x in parts[2:]]

            # Преобразуем в numpy массив для удобства
            csi_array = np.array(csi_values)

            # Вычисляем амплитуду (модуль комплексного числа)
            # CSI данные приходят как [real1, imag1, real2, imag2, ...]
            amplitudes = []
            for i in range(0, len(csi_values), 2):
                if i+1 < len(csi_values):
                    real = csi_values[i]
                    imag = csi_values[i+1]
                    amplitude = np.sqrt(real*real + imag*imag)
                    amplitudes.append(amplitude)

            # Средняя амплитуда по всем поднесущим
            mean_amplitude = np.mean(amplitudes) if amplitudes else 0

            # Сохраняем в буфер
            data_point = {
                'timestamp': timestamp,
                'csi_raw': csi_array,
                'amplitudes': np.array(amplitudes),
                'mean_amplitude': mean_amplitude,
                'received_at': datetime.now()
            }

            self.csi_buffer.append(data_point)
            self.packets_received += 1

            # Анализ в реальном времени
            self.analyze_fall_detection()

            # Статистика каждые 100 пакетов
            if self.packets_received % 100 == 0:
                elapsed = time.time() - self.start_time
                rate = self.packets_received / elapsed
                print(f"📊 Получено {self.packets_received} пакетов, скорость: {rate:.1f} пакетов/сек")

        except (ValueError, IndexError) as e:
            print(f"⚠️ Ошибка парсинга CSI: {e}, строка: {line[:50]}...")

    def _parse_rssi_data(self, line):
        """
        Парсинг RSSI данных (мощность сигнала)
        """
        try:
            parts = line.split(',')
            if len(parts) >= 3:
                timestamp = int(parts[1])
                rssi = int(parts[2])
                print(f"📡 RSSI: {rssi} dBm в {timestamp}")
        except (ValueError, IndexError):
            pass

    def analyze_fall_detection(self):
        """
        Простой алгоритм детекции падения на основе резких изменений CSI
        """
        if len(self.csi_buffer) < 10:
            return

        # Получаем последние амплитуды
        recent_data = list(self.csi_buffer)[-10:]
        recent_amplitudes = [data['mean_amplitude'] for data in recent_data]

        if not recent_amplitudes:
            return

        current_amplitude = recent_amplitudes[-1]

        # Обновляем базовую линию (медленно адаптируется к изменениям)
        if len(self.baseline_window) > 0:
            baseline = np.mean(self.baseline_window)
            deviation = abs(current_amplitude - baseline)

            # Детекция падения: резкое изменение сигнала
            if deviation > self.fall_threshold:
                self.send_alert(f"Возможное падение! Отклонение: {deviation:.2f}")

                # Сохраняем данные о событии для анализа
                self._save_event_data("fall_detected", recent_data)

        # Медленно обновляем базовую линию
        self.baseline_window.append(current_amplitude)

    def send_alert(self, message):
        """
        Отправка уведомления о событии
        """
        timestamp = datetime.now().strftime('%H:%M:%S')
        print(f"🚨 ALERT [{timestamp}]: {message}")

        # Здесь можно добавить:
        # - Отправку SMS через API
        # - Push-уведомления
        # - Запись в лог файл
        # - Отправку в Telegram бот

    def _save_event_data(self, event_type, data):
        """
        Сохранение данных о событии для последующего анализа
        """
        filename = f"event_{event_type}_{int(time.time())}.json"

        # Конвертируем numpy массивы в списки для JSON
        serializable_data = []
        for item in data:
            serializable_item = {
                'timestamp': item['timestamp'],
                'csi_raw': item['csi_raw'].tolist(),
                'amplitudes': item['amplitudes'].tolist(),
                'mean_amplitude': float(item['mean_amplitude']),
                'received_at': item['received_at'].isoformat()
            }
            serializable_data.append(serializable_item)

        with open(filename, 'w') as f:
            json.dump({
                'event_type': event_type,
                'data': serializable_data,
                'saved_at': datetime.now().isoformat()
            }, f, indent=2)

        print(f"💾 Данные события сохранены в {filename}")

    def start_monitoring(self):
        """
        Запуск мониторинга в реальном времени
        """
        print("🎯 Запуск Wi-Fi Sensing мониторинга...")
        self.is_collecting = True

        # Запускаем сбор данных в отдельном потоке
        collection_thread = threading.Thread(target=self.collect_csi_data)
        collection_thread.daemon = True  # Поток завершится при завершении программы
        collection_thread.start()

        return collection_thread

    def stop_monitoring(self):
        """
        Остановка мониторинга
        """
        print("⛔ Остановка мониторинга...")
        self.is_collecting = False
        if self.serial_conn and self.serial_conn.is_open:
            self.serial_conn.close()



def create_realtime_visualizer(lab):
    """
    Создание системы визуализации CSI данных в реальном времени
    """
    plt.ion()  # Включаем интерактивный режим matplotlib

    # Создаём окно с двумя графиками
    fig, (ax1, ax2) = plt.subplots(2, 1, figsize=(12, 8))
    fig.suptitle('Wi-Fi Sensing Laboratory - Real-time CSI Data', fontsize=14)

    def update_plots():
        """
        Обновление графиков каждые 100мс
        """
        while lab.is_collecting:
            try:
                if len(lab.csi_buffer) > 10:
                    # График 1: Амплитуды CSI во времени
                    recent_data = list(lab.csi_buffer)[-50:]  # Последние 50 точек
                    timestamps = [data['timestamp'] for data in recent_data]
                    amplitudes = [data['mean_amplitude'] for data in recent_data]

                    ax1.clear()
                    ax1.plot(timestamps, amplitudes, 'b-', linewidth=2, label='CSI Amplitude')

                    # Добавляем базовую линию и порог детекции
                    if len(lab.baseline_window) > 0:
                        baseline = np.mean(lab.baseline_window)
                        ax1.axhline(y=baseline, color='g', linestyle='--', alpha=0.7, label='Baseline')
                        ax1.axhline(y=baseline + lab.fall_threshold, color='r', linestyle='--', alpha=0.7, label='Fall Threshold')
                        ax1.axhline(y=baseline - lab.fall_threshold, color='r', linestyle='--', alpha=0.7)

                    ax1.set_ylabel('Amplitude')
                    ax1.set_title('CSI Amplitude Over Time')
                    ax1.legend()
                    ax1.grid(True, alpha=0.3)

                    # График 2: Спектрограмма (тепловая карта CSI по поднесущим)
                    if len(recent_data) >= 20:
                        # Берём последние 20 измерений
                        csi_matrix = []
                        for data in recent_data[-20:]:
                            if len(data['amplitudes']) > 0:
                                csi_matrix.append(data['amplitudes'])

                        if csi_matrix:
                            csi_matrix = np.array(csi_matrix).T  # Транспонируем для правильного отображения

                            ax2.clear()
                            im = ax2.imshow(csi_matrix, aspect='auto', cmap='viridis', interpolation='nearest')
                            ax2.set_ylabel('Subcarrier')
                            ax2.set_xlabel('Time (samples)')
                            ax2.set_title('CSI Spectrogram (Amplitude per Subcarrier)')

                            # Добавляем цветовую шкалу
                            if not hasattr(update_plots, 'colorbar'):
                                update_plots.colorbar = plt.colorbar(im, ax=ax2)
                                update_plots.colorbar.set_label('Amplitude')

                    plt.tight_layout()
                    plt.pause(0.1)  # Обновляем каждые 100мс

                else:
                    time.sleep(0.1)  # Ждём появления данных

            except Exception as e:
                print(f"Ошибка визуализации: {e}")
                break

    # Запускаем визуализацию в отдельном потоке
    viz_thread = threading.Thread(target=update_plots)
    viz_thread.daemon = True
    viz_thread.start()

    return viz_thread

# Использование системы
if __name__ == "__main__":
    print("=== Wi-Fi Sensing Laboratory v1.0 ===")
    print("Автор: Алексей")
    print("Нажмите Ctrl+C для остановки")
    print()

    # Создаём лабораторию (замените COM3 на ваш порт)
    try:
        lab = WiFiSensingLab(port='COM3', baudrate=115200)  # Windows
        # lab = WiFiSensingLab(port='/dev/ttyUSB0', baudrate=115200)  # Linux

        # Запускаем мониторинг
        collection_thread = lab.start_monitoring()

        # Запускаем визуализацию
        viz_thread = create_realtime_visualizer(lab)

        print("✅ Лаборатория запущена!")
        print("📊 Графики откроются в отдельном окне")
        print("🚨 Система детекции падений активна")
        print()

        # Главный цикл программы
        try:
            while True:
                time.sleep(1)

                # Можно добавить интерактивные команды
                # Например, изменение порога детекции падений

        except KeyboardInterrupt:
            print("\n⛔ Получен сигнал остановки...")

    except Exception as e:
        print(f"❌ Критическая ошибка: {e}")

    finally:
        # Чистое завершение работы
        if 'lab' in locals():
            lab.stop_monitoring()
        print("👋 Лаборатория остановлена. До свидания!")