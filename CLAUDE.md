# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project status

This is a 4-person team project for the Best Coding Marathon WiFi Sensing hackathon. ESP32 boards capture WiFi **CSI (Channel State Information)**, which is the amplitude and phase of the signal on each subcarrier. People moving in a room change how the signal reflects, and those changes show up in CSI.

The repo currently holds a stub README, an empty `.gitignore` and two organizer PDFs, both in Polish:
- `WiFi-Sensing-Instrukcja-final.pdf`: the setup manual. It ends once CSI data reaches the computer.
- `WiFi-Sensing-Zasady-Oceniania-final.pdf`: the rules and grading criteria.

There is no application code, build system or test suite yet. Once they exist, add the commands and architecture here.

**Theme (required):** *security / intrusion*, read broadly. The project must infer what is happening in a space from the WiFi signal and connect that to security, protection or control of the space. The organizers' examples are intruder detection, presence in a zone, people counting, telling residents from guests, fall detection, door opening, a moved object, and protecting the sensor itself from spoofing. **The project must use CSI from ESP32.** The team chooses the hardware setup, processing method and tools.

## Grading rules that shape the code

The project is **not graded at all** unless all of these hold:
- it fits the theme
- the code is in a **public GitHub repo** by presentation time
- the code was written during the hackathon. Allowed exceptions are public libraries, ESP32-CSI-Tool and other open-source projects named in the README.

**Dependencies and licenses.** The README must list every library, model and dataset with a link and its license. Check model and dataset licenses separately from code licenses. When you add a dependency, add it to the README in the same change. Prefer green licenses and tell the user before adding a yellow or red one.

| Tier | Examples | Effect on the "Code, docs & licenses" score |
|---|---|---|
| Green | MIT, BSD, Apache 2.0, ISC | No effect |
| Yellow | GPL, LGPL, MPL, AGPL | Allowed if the license terms are met; score capped at 4/5 |
| Red | No license, non-commercial (CC BY-NC), "research only", code copied without attribution | Score capped at 2/5 |

The manual adds that AI-generated code must not infringe anyone's copyright.

**Scoring** (100 points plus up to 50 bonus; each juror scores 0–5, scaled by the weight):

| Criterion | Points | What earns the top score |
|---|---|---|
| Idea & originality | 35 | An interesting approach or application, not a replay of a ready-made example. Breaks ties first. |
| Robustness to interference | 20 | Keeps working under jury-introduced interference, and the team **measured and documented** its robustness. Breaks ties second. |
| Detection effectiveness | 15 | Reliable detection, with **measured results** such as accuracy or false-alarm count. Latency also counts. |
| Code, docs & licenses | 15 | Readable code, all dependencies described, licenses listed and compliant |
| Presentation | 10 | Problem, solution, results and conclusions within the time limit |
| AI usage | 5 | Concrete examples of where AI helped and where it failed, approximate token use or cost, and conclusions |
| Bonus: demo | 30 / 10 | A live demo is worth up to 30. An unedited recording made during the hackathon is worth up to 10, and it also caps robustness at 3/5. |
| Bonus: R&D | 20 | Why this approach was chosen, rejected alternatives, failed experiments and what they taught, and comparisons such as board placements or filtering methods. A well-documented failed experiment counts as much as a successful one. |

How the jury tests robustness: **after the live demo the jury powers on extra ESP32s transmitting on the team's channel** and asks the team to repeat the scenario. They may also introduce network traffic, other people or changes to the room.

What this means for development:
- Make recordings and evaluations reproducible, so the team can report accuracy and false-alarm numbers.
- When an approach is dropped, write down why, because it is R&D bonus material.
- If a Claude suggestion clearly fails or misleads, say so to the user. It belongs in the README's AI-usage section.

## Team environment

- **The four developers use Linux, Windows 11 and macOS.** All host-side code must run on all three:
  - Never hardcode a serial port. Take it as an argument or config value. Ports appear as `/dev/ttyUSB*` on Linux, `/dev/cu.usbserial-*` or `/dev/cu.SLAB_USBtoUART` on macOS (CP210x), and `COMx` on Windows. `python -m serial.tools.list_ports -v` lists them on every OS.
  - Don't make a bash-only script the only entry point. Use `pathlib` for paths.
- **The boards are already flashed.** Day-to-day work only needs Python with `pyserial`, or any serial monitor, on any OS. The ESP-IDF toolchain is not needed unless someone reflashes. On Windows, run Python natively against `COMx`. WSL needs usbipd passthrough and isn't required for reading data.
- Only one process can hold a serial port at a time. Close any serial monitor (idf monitor, a browser serial terminal, etc.) before running a Python reader.
- **The repo doesn't yet record the flashed configuration:** which board is TX and which is RX, SSID, channel, packet rate and serial baud rate. Ask rather than guess, and add it here once known. Don't assume 115200 baud. The firmware's baud rate is set by `CONFIG_ESP_CONSOLE_UART_BAUDRATE` in its `sdkconfig`.
- When Claude reads serial data, it has to be non-interactive. Use a short `pyserial` script with a timeout or a line limit. `idf.py monitor` and `menuconfig` need an interactive terminal.

## Hardware

- **Board:** ESP32-DevKitC with an ESP-WROOM-32 module (Botland MOD-08893). It has a dual-core Xtensa LX6 at 240 MHz, 4 MB flash, 520 kB RAM, a CP210x USB-to-UART bridge, micro-USB, and **EN** (reset) and **BOOT** buttons.
- **Radio:** 802.11 b/g/n HT40, **2.4 GHz only** (2.412–2.484 GHz), so CSI is available only on 2.4 GHz channels.
- **Board count:** 2 boards plus 1 spare. The task was tested on 2, but the team may use the third.
- **Power:** micro-USB 5 V, 5–10 V on the 5V/GND pins, or 3.3 V on the 3V3/GND pins. The transmitter can run from a power bank.
- **Cables:** use micro-USB cables with **data** lines. Charge-only cables won't work.

## Data flow

The setup suggested by ESP32-CSI-Tool firmware ([repo](https://github.com/StevenMHernandez/ESP32-CSI-Tool)):
- **Transmitter, `active_sta`:** joins the receiver's network and sends packets.
- **Receiver, `active_ap`:** creates the WiFi network, collects CSI and streams it over USB serial.

The team may choose other board counts, placements or modes, such as `passive`.

Serial output from the receiver:
- Each measurement is one line starting with `CSI_DATA`.
- A line holds metadata (MAC, RSSI, channel, timestamps, …) followed by raw CSI values in `[...]`.
- Readers must skip non-`CSI_DATA` lines, such as boot logs and the partial line seen at connect time.
- The exact field order and the layout of the CSI value pairs are in the ESP32-CSI-Tool README and its `python_utils/` scripts. Check there rather than guessing.

For a quick check that data is arriving, any serial monitor works, as does https://googlechromelabs.github.io/serial-terminal/ in Chrome.

Derived (not from the organizers): each `CSI_DATA` line carries the sender's MAC, and the jury's interference boards will transmit on the team's channel. Check on real data whether frames from foreign stations show up. If they do, filtering to the team transmitter's MAC is the first line of defense.

## Signal processing

From the manual:
- Human motion changes CSI slowly, from fractions of a Hz up to roughly 10–20 Hz. Changes caused by data transmission are usually faster, so frequency-domain filtering helps separate the two.
- Calibrating the board before real measurements is reasonable.
- **Don't move the boards during measurements.** Even a small shift changes the CSI characteristics.

Derived:
- CSI is sampled at the packet rate, so the highest frequency it can resolve is half that rate. At 20 pkt/s that limit is 10 Hz, which cuts into the motion band. The fair-play rules push for a low rate, so choose it deliberately.
- Moving a board invalidates any recorded baseline, such as an empty room.

## Event fair play

- Keep the packet rate as low as practical. Every team shares the 2.4 GHz band, and several teams may share one channel. Organizers may assign channels and rates.
- Don't run hotspots or extra access points without organizer approval. The team's own ESP32s are exempt.
- Laptops and phones should preferably use 5 GHz.
- Deliberately disrupting other teams means disqualification. Jury robustness tests are exempt. The first violation brings a warning; further deliberate violations cost the team 10 points in total.
- Derived: if the team runs its own interference tests with extra transmitters, keep them short and low-rate so they don't disrupt teams on the same channel.

## Reflashing (only if needed)

The manual's toolchain targets Ubuntu, including inside WSL2. Building the firmware natively on macOS or Windows hasn't been tested. ESP32-CSI-Tool needs **ESP-IDF v4.3 with Python 3.9**; ESP-IDF 5.x and 6.x may not compile it without code changes. Skip `./install.sh`, because it may pick the wrong Python. In WSL, clone into `~`, never `/mnt/c`: builds on the Windows drive are very slow and fail with permission errors.

```bash
# one-time install
sudo apt install -y git wget flex bison gperf cmake ninja-build ccache \
    libffi-dev libssl-dev dfu-util libusb-1.0-0 software-properties-common
sudo add-apt-repository -y ppa:deadsnakes/ppa && sudo apt update
sudo apt install -y python3.9 python3.9-venv python3.9-dev python3.9-distutils
git clone -b v4.3 --recursive https://github.com/espressif/esp-idf.git ~/esp-idf-v4.3
cd ~/esp-idf-v4.3 && python3.9 tools/idf_tools.py install && python3.9 tools/idf_tools.py install-python-env
#   if install-python-env fails: rm -rf ~/.espressif/python_env/ and rerun both
git clone https://github.com/StevenMHernandez/ESP32-CSI-Tool.git ~/ESP32-CSI-Tool

# activation: the manual's `get_idf` alias is not available in Claude's non-interactive shells,
# so prefix every idf.py call with both sources
source ~/.espressif/python_env/idf4.3_py3.9_env/bin/activate && source ~/esp-idf-v4.3/export.sh

cd ~/ESP32-CSI-Tool/active_ap      # then repeat for active_sta
idf.py menuconfig                  # interactive: ask the user to run it (S = save, Q = quit)
idf.py build
idf.py -p <PORT> flash             # add `monitor` only in an interactive terminal (exit with Ctrl+])
idf.py fullclean                   # after config changes if the build misbehaves
```

If the build fails with the CMake 4.x error "Compatibility with CMake < 3.5 has been removed", run `sed -i '1s/.*/cmake_minimum_required(VERSION 3.5)/' ~/esp-idf-v4.3/components/mbedtls/mbedtls/CMakeLists.txt`, then `idf.py fullclean`.

Required `menuconfig` settings, under "ESP32 CSI Tool Config":

| Setting | Value |
|---|---|
| WiFi SSID / Password | Identical on both boards. The SSID should be unique to the team, e.g. `TEAM07_CSI` |
| WiFi Channel | Identical on both boards. Pick the least busy one (`netsh wlan show networks mode=bssid` on Windows, `nmcli dev wifi list` on Linux) |
| Packet TX rate | Low, 20–100 pkt/s to start |
| Send CSI to serial / collect & print CSI | On for the receiver (default on `active_ap`, off on `active_sta`) |

**On the receiver**, also enable `Component config > Wi-Fi > WiFi CSI (Channel State Information)`. It is off by default. Without it there is no `CSI_DATA`, or the board keeps rebooting. After enabling it, run `fullclean` and rebuild.

**Flashing from any OS with esptool.** This only needs Python. Run it from the project's `build/` directory:

```bash
python -m esptool --chip esp32 -p <PORT> -b 460800 write_flash --flash_mode dio --flash_freq 40m --flash_size 2MB \
  0x1000 bootloader/bootloader.bin 0x8000 partition_table/partition-table.bin 0x10000 active-ap.bin   # or active-sta.bin
```

On Windows, the manual recommends Espressif's Flash Download Tool with these settings: ChipType ESP32, WorkMode Develop, LoadMode UART, SPI 40 MHz, DIO, 460800 baud, and the three files at the addresses above.

**WSL USB:** in an Administrator PowerShell, run `usbipd list` to find the CP210x device's BUSID. Run `usbipd bind --busid <ID>` once per board and `usbipd attach --wsl --busid <ID>` after every replug.

**Troubleshooting:**
- "Permission denied" on the port (Linux): run `sudo usermod -aG dialout $USER`, then log out and back in.
- "Failed to connect": hold **BOOT** while flashing, try another cable or lower the baud rate.
- Transmitter doesn't join the receiver: check that SSID, password and channel match.

## Missing references

The manual refers to a board guide, `esp32-devkitc_getting_started_guide_en.pdf`, that isn't in the repo.
