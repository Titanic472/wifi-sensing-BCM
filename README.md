# wifi-sensing-BCM
wifi sensing project for best coding marathon


libki:
esp-csi
git clone https://github.com/espressif/esp-csi

## Python environment setup

Every developer creates their own `.venv` in the repo root (it is in `.gitignore` and is not shared). Run all commands from the repo root.

**1. Create the virtual environment**, using one of these:

- [uv](https://docs.astral.sh/uv/) (recommended; its Python builds include `tkinter`):
  ```bash
  uv venv --managed-python --python 3.12
  ```
- VS Code: **Python: Create Environment** → Venv → choose CPython (on Windows, not the MSYS2 interpreter).

**2. Activate it:**

| OS | Command |
|---|---|
| macOS, Linux | `source .venv/bin/activate` |
| Windows (PowerShell) | `.\.venv\Scripts\Activate.ps1` |

VS Code activates it automatically once `.venv` is selected as the interpreter.

**3. Install dependencies** (in the activated environment):

```bash
uv pip install -r requirements.txt      # with uv
python -m pip install -r requirements.txt   # without uv
```

**4. `tkinter`** (needed by the demo visualiser) is part of the Python interpreter, not a pip package, so it cannot be installed into `.venv`. It is included with uv-managed Python and the python.org installers. Otherwise:

- Linux (Ubuntu/Debian): `sudo apt install python3-tk`
- macOS with Homebrew Python: `brew install python-tk@<version>`, e.g. `python-tk@3.15`

Check with `python -c "import tkinter"`.

Without activating, call the venv's Python directly: `.venv/bin/python` on macOS/Linux, `.\.venv\Scripts\python.exe` on Windows.

## Python data analyzer

Run the analyzer with the serial port used by the ESP32 (in the activated environment):

```bash
python analiza_danych.py --port COM3
```

The port is `COMx` on Windows, `/dev/ttyUSB*` on Linux and `/dev/cu.usbserial-*` or `/dev/cu.SLAB_USBtoUART` on macOS. `python -m serial.tools.list_ports -v` lists them.

Use `--baudrate` to change the serial speed (default: `115200`).

## Demo visualiser

A window whose background is white when someone is present (`anybody_here = True`) and black otherwise:

```bash
python demo_visualiser/app.py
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
6. Press **Space** in the terminal to toggle `anybody_here` (torch on/off), **q** to quit. The screen also turns red while the torch is on.

From other code, the torch follows the `anybody_here` flag:

```python
from phone_torch import PhoneTorch

torch = PhoneTorch()
torch.start()               # port 8765 by default
torch.anybody_here = True   # torch ON
torch.anybody_here = False  # torch OFF
```

Use `localhost` through `adb reverse`, not the laptop's IP address: Chrome only allows camera (and therefore torch) access on secure origins, and `localhost` counts as one.
Space toggles `anybody_here` for testing without hardware; Esc closes the window.

## Dependencies and licenses

No models or datasets are used.

### Python packages (`requirements.txt`)

| Library | Version tested | License |
|---|---|---|
| [NumPy](https://github.com/numpy/numpy) | 2.5.5 | BSD-3-Clause (bundled parts: 0BSD, MIT, Zlib, CC0-1.0) |
| [Matplotlib](https://github.com/matplotlib/matplotlib) | 3.11.2 | [Matplotlib License](https://matplotlib.org/stable/project/license.html) (PSF-based, BSD-compatible) |
| [pySerial](https://github.com/pyserial/pyserial) | 3.5 | BSD-3-Clause |

Installed automatically as dependencies of Matplotlib:

| Library | Version tested | License |
|---|---|---|
| [contourpy](https://github.com/contourpy/contourpy) | 1.4.0 | BSD-3-Clause |
| [cycler](https://github.com/matplotlib/cycler) | 0.12.1 | BSD-3-Clause |
| [fontTools](https://github.com/fonttools/fonttools) | 4.69.1 | MIT |
| [kiwisolver](https://github.com/nucleic/kiwi) | 1.5.1 | BSD-3-Clause |
| [packaging](https://github.com/pypa/packaging) | 26.4 | Apache-2.0 OR BSD-2-Clause |
| [Pillow](https://github.com/python-pillow/Pillow) | 13.0.0 | MIT-CMU |
| [pyparsing](https://github.com/pyparsing/pyparsing) | 3.3.3 | MIT |
| [python-dateutil](https://github.com/dateutil/dateutil) | 4.0.0 | BSD-3-Clause |
| [tzdata](https://github.com/python/tzdata) | 2026.6 | Apache-2.0 |

### Python standard library

| Component | License |
|---|---|
| [Python](https://www.python.org/) (incl. `tkinter`) | [PSF License](https://docs.python.org/3/license.html) |
| [Tcl/Tk](https://www.tcl-lang.org/) (used by `tkinter`) | [Tcl/Tk License](https://www.tcl-lang.org/software/tcltk/license.html) (BSD-style) |

### ESP32 firmware

| Library | License |
|---|---|
| [ESP-IDF](https://github.com/espressif/esp-idf) (`esp_wifi`, `esp_now`, FreeRTOS, …) | Apache-2.0 |
| [esp-csi](https://github.com/espressif/esp-csi) | Apache-2.0 |

### Tools (not shipped with the code)

| Tool | License |
|---|---|
| [uv](https://github.com/astral-sh/uv) | MIT OR Apache-2.0 |
