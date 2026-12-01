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
## Phone torch (demo alarm light)

`phone_torch.py` turns an Android phone's torch on and off from Python. It uses only the Python standard library. The phone runs a web page (`torch.html`) in Chrome, connected to the laptop over USB.

1. On the phone, enable **Developer options → USB debugging** and plug it into the laptop.
2. Install `adb` from [Android SDK Platform-Tools](https://developer.android.com/tools/releases/platform-tools) (a tool used for setup; not a code dependency).
3. Forward the port over USB (repeat after every replug):
   ```
   adb reverse tcp:8765 tcp:8765
   ```
4. Start the app:
   ```
   python phone_torch.py
   ```
5. In Chrome on the phone open `http://localhost:8765`, tap **Start** and allow camera access.
6. Type `on` / `off` in the terminal. The screen also turns red while the torch is on.

Use `localhost` through `adb reverse`, not the laptop's IP address: Chrome only allows camera (and therefore torch) access on secure origins, and `localhost` counts as one.
