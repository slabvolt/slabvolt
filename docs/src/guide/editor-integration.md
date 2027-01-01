# Editor integration and virtual serial port

Slabvolt exposes a local JSON-RPC 2.0 control server (`slabvolt serve`), a virtual serial port (RFC 2217, raw TCP, and Unix PTY), and a debounced firmware watcher so VS Code, the Arduino IDE, `esptool`, `idf.py`, and CI scripts can drive a simulated circuit the same way they drive a physical board.

## Starting the headless control server

```bash
slabvolt serve circuits/demos/blink.circuit.toml \
  --listen 127.0.0.1:4444 \
  --rfc2217 127.0.0.1:4000 \
  --watch ./build/app.elf
```

On Unix you can also expose a Unix domain socket (`--unix /tmp/slabvolt.sock`) and a real OS pseudoterminal (`--pty`, which prints a `/dev/pts/N` slave path).

When `slabvolt serve` starts, it writes a JSON session discovery file (`$XDG_RUNTIME_DIR/slabvolt-session.json` by default, or `--session-file PATH`) containing the bound addresses, PID, protocol version, serial endpoints, and the per-session random bearer token. The session file is removed automatically on clean shutdown.

## JSON-RPC 2.0 Control API (I1)

Requests and responses are newline-delimited JSON-RPC 2.0 objects over loopback TCP (`127.0.0.1`) or the Unix domain socket. **Every request must include the per-session `token`** (either at top level or inside `params.token`); requests with a missing or invalid token are rejected with error code `-32001` (`Unauthorized`).

Example request:

```json
{"jsonrpc":"2.0","id":1,"token":"<64-hex-token>","method":"circuit.status"}
```

### Supported methods

| Method | Parameters | Description |
|---|---|---|
| `session.info` | none | Returns protocol version, Slabvolt version, active MCU refdes, circuit/watch paths, and serial endpoints. |
| `session.shutdown` | none | Stops the server cleanly and removes the session file. |
| `circuit.status` / `sim.state` | none | Returns `running`, `sim_time_ps`, `sim_time_s`, `speed`, `mcu_refdes`, `strapping`, `en_high`, `gpio9_high`, `reset_count`, `firmware_reloads`, `uart_tx_bytes`, and net voltages (`nodes`). |
| `sim.play` / `sim.run` | none | Starts continuous background simulation stepping. |
| `sim.pause` | none | Pauses simulation at the next quantum boundary. |
| `sim.step` | `duration_us` (default `1000`) or `duration_ps` | Advances simulation time deterministically and returns updated status. |
| `sim.reset` | `mode`: `"en"` (default), `"power_on"`, or `"download"` | Resets the MCU while preserving analog circuit state. `"download"` latches `GPIO_STRAP_REG` to `0x04` (`STRAP_DOWNLOAD`). |
| `sim.setSpeed` | `speed` (`> 0.0`) | Sets the real-time speed multiplier. |
| `firmware.load` / `firmware.reload` | `path` or `data_base64` | Loads an ELF or ESP flash image (`.bin`) into the MCU and performs a clean EN reset while preserving analog circuit state. |
| `flash.write` | `offset`, `path` or `data_base64`, optional `reset` | Writes bytes into SPI flash at `offset` and optionally resets the MCU. |
| `uart.send` | `text` or `data_base64` | Queues host bytes into UART0 RX. |
| `uart.read` | `offset` (default `0`) | Reads captured UART0 TX bytes from `offset` onward (returns `text`, `data_base64`, and `next_offset`). |
| `serial.ports` | none | Returns active `rfc2217_url`, `raw_tcp_addr`, and `pty_path` endpoints. |
| `watch.status` | none | Returns the active `watch_path` and `firmware_reloads` counter. |

## Virtual serial port (I2)

Slabvolt exposes the MCU's UART0 over three local transports:

1. **RFC 2217 (`--rfc2217 127.0.0.1:<port>`):** Full Telnet `IAC` / `COM-PORT-OPTION` (option 44) negotiation for baud rate, framing, `IAC IAC` byte escaping, and DTR/RTS modem control lines.
   - **VS Code (ESP-IDF / PlatformIO):** Set `idf.port` or `upload_port` / `monitor_port` to `rfc2217://127.0.0.1:4000`.
   - **Arduino IDE / CLI & `esptool`:** Pass `--port rfc2217://127.0.0.1:4000`.
2. **Raw TCP (`--raw-serial 127.0.0.1:<port>`):** Unescaped byte stream directly bridged to UART0 TX/RX for simple serial monitors.
3. **Unix PTY bridge (`--pty` on Linux/macOS):** Opens a raw pseudoterminal pair and prints the slave device path (e.g. `/dev/pts/4`) for tools that require a real OS serial device.

### ESP32-C3 DTR/RTS auto-reset truth table

The RFC 2217 server models the classic two-NPN (S8050) ESP32-C3 auto-reset circuit plus the EN RC rise-time delay:

| DTR | RTS | EN | GPIO9 | Effect |
|---|---|---|---|---|
| 0 | 0 | 1 | 1 | Running / idle |
| 1 | 1 | 1 | 1 | Running / idle (or EN RC charging when stepping from `0, 1`) |
| 0 | 1 | 0 | 1 | Chip held in reset (`EN` low) |
| 1 | 0 | 1 | 0 | `EN` released while `GPIO9` low -> **ROM download mode reset** (`STRAP_DOWNLOAD = 0x04`) |

Transitioning from `(DTR=0, RTS=1)` to `(DTR=0, RTS=0)` releases `EN` with `GPIO9` high and triggers a normal SPI flash boot reset (`STRAP_SPI_BOOT = 0x0c`).

## Build-folder watch and hot reload (I4)

Pass `--watch <FILE.elf|FILE.bin|BUILD_DIR>` (with optional `--debounce-ms`, default `100`) to automatically reload updated firmware whenever your build finishes. Hot reload resets the MCU cleanly with the new binary while **preserving the analog circuit state** (simulation time, capacitor voltages, pot positions, and PSU setpoints).

## Security rules

- **Loopback-only binding:** All TCP listeners (`--listen`, `--rfc2217`, `--raw-serial`) validate `addr.ip().is_loopback()` and refuse non-loopback addresses such as `0.0.0.0`.
- **Per-session random token:** Every session generates a fresh 256-bit CSPRNG token (`getrandom`) checked in constant time on every JSON-RPC request.
- **0600 session file & Unix socket:** On Unix, the session discovery file and Unix domain socket are created with mode `0600` (owner read/write only) and removed on shutdown.
- **No secrets in logs:** `SessionToken`'s `Debug` implementation prints `[REDACTED]`, and `slabvolt serve` never prints the token to stdout or stderr.
