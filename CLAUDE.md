# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project status

Group WiFi sensing project for the Best Coding Marathon. ESP32 boards capture WiFi **CSI (Channel State Information)**, the per-subcarrier amplitude and phase of the signal. People moving in a room change how the signal reflects, and that shows up in CSI. The repo currently holds only the organizers' setup manual (`WiFi-Sensing-Instrukcja-final.pdf`, Polish). The manual stops once CSI data reaches the computer; what the team builds on top of it is the team's choice. There is no application code, build system or tests yet. Update this file once they exist.

Licensing rule from the organizers: third-party repos may be used, but check their licenses. The same applies to AI-generated code: it must not infringe anyone's copyright.

## Team environment

- Developers work on **Linux, macOS and Windows**. Host-side code (reading serial data, processing CSI) must run on all three. In particular, never hardcode a serial port: it's `/dev/ttyUSB*` on Linux and WSL, `COMx` on Windows and `/dev/cu.*` on macOS. Take it as an argument or config value.
- **The ESP32s are built, flashed and tested on Windows with WSL2 (Ubuntu).** The firmware toolchain below targets that setup. Building the firmware natively on macOS or Linux hasn't been tested by the team.
- The firmware ([ESP32-CSI-Tool](https://github.com/StevenMHernandez/ESP32-CSI-Tool)) and ESP-IDF are cloned into the WSL home directory (`~/ESP32-CSI-Tool`, `~/esp-idf-v4.3`), **outside this repo**.

## Hardware and data flow

- 2× ESP32-DevKitC (+1 spare that may also be used), connected over micro-USB **data** cables (charge-only cables won't work). Windows may need the CP210x USB driver, which is usually already installed.
- Suggested topology using ESP32-CSI-Tool firmware:
  - **Transmitter** = `active_sta`: joins the receiver's network and sends packets. It can run on a power bank.
  - **Receiver** = `active_ap`: creates the WiFi network, collects CSI and streams it to the PC over USB serial.
  - The team chooses the board count, placement and mode (e.g. `passive`).
- Serial output: one measurement per line, each starting with `CSI_DATA`. A line holds metadata (MAC, RSSI, channel, …) followed by raw CSI values in `[...]`. The exact field order is in the ESP32-CSI-Tool README. Read it with `pyserial` or with the scripts in ESP32-CSI-Tool's `python_utils/`.

## Firmware toolchain (WSL2 Ubuntu; pinned versions matter)

ESP32-CSI-Tool needs **ESP-IDF v4.3 with Python 3.9**. ESP-IDF 5.x/6.x may fail to compile it without code changes. Don't use `./install.sh`, because it may pick the wrong Python.

In WSL, always clone into `~`, never into `/mnt/c`. Building on the Windows drive is very slow and fails with permission errors.

```bash
# one-time install
sudo apt update
sudo apt install -y git wget flex bison gperf cmake ninja-build ccache \
    libffi-dev libssl-dev dfu-util libusb-1.0-0 software-properties-common
sudo add-apt-repository -y ppa:deadsnakes/ppa && sudo apt update
sudo apt install -y python3.9 python3.9-venv python3.9-dev python3.9-distutils

git clone -b v4.3 --recursive https://github.com/espressif/esp-idf.git ~/esp-idf-v4.3
cd ~/esp-idf-v4.3
python3.9 tools/idf_tools.py install
python3.9 tools/idf_tools.py install-python-env   # if it fails: rm -rf ~/.espressif/python_env/ and rerun both
git clone https://github.com/StevenMHernandez/ESP32-CSI-Tool.git ~/ESP32-CSI-Tool

# environment activation (the manual defines this as the `get_idf` alias in ~/.bashrc)
source ~/.espressif/python_env/idf4.3_py3.9_env/bin/activate && source ~/esp-idf-v4.3/export.sh
```

**When Claude runs commands:** each Bash call starts a new non-interactive shell, so the `get_idf` alias isn't available and the environment doesn't persist. Put the two `source` commands in the same command line as every `idf.py` call.

If you see the CMake 4.x error "Compatibility with CMake < 3.5 has been removed", patch mbedtls, then run `idf.py fullclean`:
```bash
sed -i '1s/.*/cmake_minimum_required(VERSION 3.5)/' ~/esp-idf-v4.3/components/mbedtls/mbedtls/CMakeLists.txt
```

### Build / flash / monitor (each project separately: `active_ap`, then `active_sta`)

```bash
cd ~/ESP32-CSI-Tool/active_ap
idf.py menuconfig                    # interactive TUI: S = save, Q = quit
idf.py build
idf.py -p /dev/ttyUSB0 flash monitor # exit monitor with Ctrl+]
idf.py fullclean                     # after config changes if the build misbehaves
```

`idf.py menuconfig` and `idf.py monitor` need an interactive terminal, so Claude can't run them. Ask the user to run `menuconfig`. To check serial output, use a short `pyserial` script with a timeout or line limit, or `idf.py flash` without `monitor`.

**USB in WSL:** WSL can't see USB devices by default. From PowerShell running as Administrator:
```powershell
winget install usbipd
usbipd list                          # find the CP210x device's BUSID
usbipd bind --busid <BUSID>          # once per board
usbipd attach --wsl --busid <BUSID>  # after every replug
```
Then the board appears as `/dev/ttyUSB*` in WSL. If you get "permission denied" on the port, run `sudo usermod -aG dialout $USER`, then log out and back in.

**Flashing from Windows (the manual's recommended method):** copy the build folder to the Windows drive, e.g. `cp -r ~/ESP32-CSI-Tool/active_sta/build /mnt/c/Users/<USER>/Desktop/build_sta`. Then flash with Espressif's Flash Download Tool (ChipType ESP32, WorkMode Develop, LoadMode UART; SPI 40 MHz, DIO; 460800 baud) or with esptool. Run esptool from the `build/` directory:
```bash
python -m esptool --chip esp32 -p <PORT> -b 460800 write_flash --flash_mode dio --flash_freq 40m --flash_size 2MB \
  0x1000 bootloader/bootloader.bin 0x8000 partition_table/partition-table.bin 0x10000 active-ap.bin   # or active-sta.bin
```
If it can't connect, hold **BOOT** while flashing, or try another cable or a lower baud rate.

### Required menuconfig settings (under "ESP32 CSI Tool Config")

| Setting | Value |
|---|---|
| WiFi SSID / Password | Identical on both boards. The SSID should be unique to the team, e.g. `TEAM07_CSI` |
| WiFi Channel | Identical on both boards; pick the least busy one (`netsh wlan show networks mode=bssid` on Windows, `nmcli dev wifi list` on Linux) |
| Packet TX rate | Low, 20–100 pkt/s to start |
| Send CSI to serial / collect & print CSI | **On for the receiver** (default on `active_ap`, off on `active_sta`) |

**Receiver only:** also enable `Component config > Wi-Fi > WiFi CSI (Channel State Information)`. It is off by default. Without it there is no `CSI_DATA`, or the board keeps rebooting. After enabling it, run `fullclean` and rebuild.

## Event rules (shared RF environment)

- All teams share the same band, so keep the packet rate as low as practical. Organizers may assign channels and rates if needed.
- Don't run hotspots or extra access points without organizer approval. The team's own ESP32s are exempt.
- Laptops and phones should preferably use 5 GHz.

## Signal processing

From the manual:
- Human motion changes CSI slowly, from fractions of a Hz up to roughly 10–20 Hz ("kilkunastu herców"). Changes caused by data transmission are usually faster, so frequency-domain filtering helps separate the two.
- Calibrating the board before real measurements is a reasonable step.
- Don't move the boards during measurements. Even a small shift changes the CSI characteristics.

Derived (not in the manual):
- CSI is sampled at the packet rate, so the highest frequency you can resolve is half of it. At 20 pkt/s that's 10 Hz, which cuts into the motion band. This conflicts with the rule to keep the packet rate low, so pick the rate deliberately.
- If you record a baseline (e.g. an empty room), moving a board afterwards invalidates it.

## Missing references

The manual refers to a board guide (`esp32-devkitc_getting_started_guide_en.pdf`, "in this folder") that isn't in the repo.
