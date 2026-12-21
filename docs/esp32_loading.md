# ESP32 controllers

A Donder controller receives a compiled show for its own outputs. It runs
the same player as Preview and evaluates frames locally. The desktop
sends transport commands, changes to the show and live console events.

Supported hardware is a classic ESP32 with 4 MB flash and a 40 MHz crystal,
dual core and rated for 240 MHz, without flash encryption or secure boot.

## Set up a controller

1. Build and flash the firmware as described in the
   [firmware README](../firmware/esp32/README.md). The editor does not install
   firmware; it assumes a discovered controller already runs it.
2. Power the controller. With no saved network it hosts a 2.4 GHz WPA2 access
   point named `Donder-XXXX` (the last four hex digits of its MAC address),
   password `12345678` (`ACCESS_POINT_PASSWORD`), at `192.168.4.1`. Join it
   from the computer; its DHCP server offers no gateway, so a wired connection
   keeps the computer's internet route.
3. In the project overview, add a **Donder controller** and choose the discovered
   device.
4. Turn on live output in the sequence toolbar and press Play.

The controller's ID is its factory MAC address. A rename changes only the name
the editor shows, never the access point's name. **Join network** saves a
2.4 GHz WPA2 network and restarts; the controller then joins that network at
boot and falls back to its own access point if it cannot join within 20 seconds.

Reflash controllers whenever loader or show format code changes. The editor connects
only to controllers whose `format` record matches its own show format, and tells you to
update the firmware otherwise.

## Discovery

Each controller advertises `_donder._tcp` over mDNS as `donder-<id>.local`.
TXT records carry `id`, `name`, `format` and
`network` (`accessPoint` or `station`). The editor lists every advertised
controller. It browses only while live output is on or while a Donder
controller's settings or the controller form are open; otherwise it binds no
mDNS socket. While live output is on it connects to each Donder controller in
the project that runs a matching format.

## Storage and shows

The controller stores its name and optional station network in LittleFS
in the `donder` partition. Boot recovery can format an unusable filesystem or
replace a damaged settings record with defaults.

Shows live only in RAM. A controller boots without a show. Its image and
exact playback workspace share a 64 KiB region reclaimed from the bootloader.
The workspace includes console state. The network and temporary admission
allocations use a separate 62 KiB heap.

For a full upload (`PUT /show`), the controller stops playback, receives one
image into the reclaimed region, validates it and replies `LOADED`. It sends
black while receiving the transfer. A failed or interrupted full upload
leaves no active show.

A delta (`PUT /show/delta`, `donder_device_protocol::delta`) turns the show the
controller holds into another in place, between two frames, and the show keeps
its transport: it plays on from where it was. The delta names the show it
applies to, which must be the one the controller holds (or the reply is 409
Conflict), and the show it makes, whose identity is checked after it applies.
Its operations keep, drop and insert runs of the show's 32-bit words, front to
back; kept runs move in two passes, those moving toward the start first and
then those moving toward the end, so no run is overwritten before it moves. A
delta that fails after applying leaves no show loaded, and the editor sends
the whole show instead.

### Capacity and validation

The editor checks each selected image before sending it. A capacity
diagnostic names the required and available storage, the largest contributors
and ways to reduce them. For example, trimming image resources can help
when effect data dominates. Shortening pixel ranges can help when pixel
colors or scan buffers dominate. See [output selection](output_selection.md)
for why an operator may still need pixels outside a selected route.

The loader checks both whole and patched images. It validates the format,
length, checksum, instructions, control flow, resources, routing and workspace.
The show must fit in 65,536 bytes including its workspace. A controller has
at most four outputs, each containing whole RGB pixels up to 200 per lane.
The longest lane sets the physical frame-rate limit.

The device returns HTTP 422 for a rejected image. A wrong delta base
returns 409 before any bytes change. A failure to allocate temporary
storage for a delta returns 503. An unavailable controller or a rejected show
appears in the live-output status. Other controllers continue independently.

A panic restarts the controller. The reference board prints `LOADER PANIC`
and the message on the serial port. On a Dig-Quad, UART pins drive LEDs.

### Protocol

The [shared protocol](../crates/donder-device-protocol/src/lib.rs) defines
the messages and paths. Anyone who can reach the device on the network can
use the HTTP endpoints. Use a trusted network. The controller listens on
port 80 and disables Nagle's algorithm for stream sockets.

| Request | Purpose |
| --- | --- |
| `PUT /show`, `PUT /show/delta` | Upload or update a show |
| `POST /frame` | Evaluate a tick for a [checksum comparison](../firmware/esp32/README.md#uploading-and-measuring) |
| `PUT /name` | Change the display name using 1 to 32 bytes of UTF-8 |
| `PUT /network` | Send `{"ssid":"...","password":"..."}` or an empty body to restore access point mode |
| `GET /transport`, `POST /transport/stop` | Read transport state or stop playback |
| `POST /control` | Submit JSON clock or scheduling commands |

## Editor playback

In the project, select a controller by device ID and number its physical
outputs consecutively from 1. Live output starts off when the editor opens
or changes projects. Enable the antenna button to send shows to controllers.
Disabling it releases the controllers and stops active streams.

Playback controls take effect in the editor immediately. In the background
the editor connects to each available controller, stops any previous show
on connection and synchronizes the clock. It prepares an image for the
selected outputs and checks whether the controller already holds it. A
delta is eligible if the editor has the matching base and the delta is
smaller than half the new image. A full upload can briefly darken the
controller.

The editor schedules playback on the device clock, accounting for the
position that playback will have reached at the shared deadline. It
schedules the next loop or range boundary after the previous command
has taken effect. Pause holds the current position. Seek pauses at the
new position. Stop returns home and blacks out the lights. Opening another
sequence while performing leaves the performance running.

### Frame timing

A schedule carries a speed in show microseconds per wall second. In scaled
mode, the output rate follows that speed. In constant mode the output
rate stays at the authored frame rate while show time runs slower or faster.
Both modes sample elapsed show time and respect the longest lane's physical
limit. At 200 pixels a lane the wire needs 6 ms for data and 0.3 ms to
reset, giving a maximum of 158 whole frames per second. This is a wire
limit. A controller can miss deadlines on a computationally expensive show.

A stopped or unloaded controller sends black at 30 fps. Frame pacing
retains fractional microseconds between latches. A pending command or
sequence end can interrupt a long frame interval at slow speeds.

## Performing

While a performance plays with live output on, the editor connects each Donder
controller as it does for a sequence, then plays the console on it: it
prepares the controller's part of the console, uploads it unless the
controller holds it, and schedules every connected controller to play from the
session clock's position at a shared deadline. The editor opens one TCP
connection to port 81 on each joining controller.
The controller acknowledges each 13-byte message after accepting it.
`Reset` starts an ordered replay, and `Ready` lets the controller render
once it has the entire prefix. An event carries its kind, time in ticks,
control, happening, note or 255, and value. Each connection plays the loaded
console from its start; `Replayed` inputs apply at their times, and `Live`
inputs at the show time they arrive, never earlier than the input before.
Routing runs on the controller, like on the editor. An edit arms the console
again and every controller joins again, taking an upload when its part
changed. When a connection ends, or stops answering keepalives for 6 s, the
controller releases every held control; the editor reconnects each second and
replays every input so far.

## Clock synchronization

- **Exchanges.** Eight UDP four-timestamp exchanges, sent to the
  controller's own address on its HTTP port, keep the
  smallest round trip, after subtracting the controller's reply processing
  time. Requests carry `DCLK` and an 8-byte nonce. Replies
  carry `DCLK`, the nonce, a boot identity and receive/send timestamps (32
  bytes, little endian).
- **Control commands.** JSON commands are externally tagged (`syncClock`,
  `schedule`) with camel-case fields; unknown fields are rejected.
- **Freshness.** Sync refreshes every 5 s, and drift is estimated over at least
  30 s. The editor shows the estimated one-way uncertainty but never refuses to
  play over a slow network; a larger value only loosens light-to-audio sync. A
  sync older than 15 s blocks new commands, but a running show continues
  through a network outage.
- **Scheduling.** A schedule takes effect the controller's 20 ms lead
  (`SCHEDULE_LEAD_MICROS`) after it is sent, plus the slowest controller's
  recent command round trip and clock uncertainty. The editor sends it to every
  controller at once, with the position the transport reaches at that moment.
  Each controller holds one pending command, which a later one replaces. A
  controller that does not accept a schedule is released.
- **Command checks.** Boot identity, clock-master identity, command order and
  the show's id and size are checked before a scheduled command is accepted,
  and its start must be at least `SCHEDULE_LEAD_MICROS` ahead. A clock estimate is accepted when
  its boot identity matches. The id is the CRC32 in the show header.
  The controller verifies it on admission and checks both id and size before
  applying a delta.
- **Playback timing.** Frames follow elapsed show time, so a late evaluation
  skips frames rather than drifting.

The uncertainty estimate assumes roughly symmetric network paths. Physical
multi-controller alignment and speaker latency have not been measured.

## Output

Sequence evaluation, encoding and DMA run on core 1. Core 0 handles Wi-Fi,
HTTP, DHCP, mDNS and flash storage. Core 1 starts before the network, so joining a missing
network never delays output. The UDP buffers for DHCP and mDNS live in
the 8 KiB RTC fast memory, which only core 0 can address, leaving main DRAM to
the core 0 stack and the network heap.

Four WS281x outputs of up to 200 RGB pixels each are driven by I2S1 in 8-bit
parallel mode at 2.4 MHz. Each bit is three samples (`100` for zero, `110` for
one), and two DMA buffers let the next frame be encoded while the current one
transmits.

- **Reference board** (`pnpm firmware:build`): GPIO13, GPIO18, GPIO21 and GPIO25.
- **QuinLED Dig-Quad v2/v3** (`pnpm firmware:build --board dig-quad`): LED1–LED4
  on GPIO16, GPIO3, GPIO1 and GPIO4. Confirm the module first, because other
  modules may swap GPIO1 and GPIO3.
  - Unplug the ESP32 module from the Dig-Quad to flash firmware over USB.
  - UART0 is handed over to LED output during boot, so serial capture is
    unavailable on this board.

Device timing and DMA completion do not show that LEDs lit. Hardware results state
separately whether LEDs or an oscilloscope were attached.
