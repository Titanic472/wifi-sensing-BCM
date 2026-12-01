# wifi-sensing-BCM
wifi sensing project for best coding marathon


libki:
esp-csi
git clone https://github.com/espressif/esp-csi

## Python data analyzer

In VS Code, create a project virtual environment using **Python: Create Environment** and choose CPython (not the MSYS2 interpreter). Then install dependencies:

```powershell
.\.venv\Scripts\python.exe -m pip install -r requirements.txt
```

Run the analyzer with the serial port used by the ESP32:

```powershell
.\.venv\Scripts\python.exe analiza_danych.py --port COM3
```

Use `--baudrate` to change the serial speed (default: `115200`).