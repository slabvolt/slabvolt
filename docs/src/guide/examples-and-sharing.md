# Official examples and sharing a project

The desktop app includes five official starter examples, and you can share a
circuit as a file-based project pack. The design is in
[`docs/design/examples-and-sharing.md`](https://github.com/slabvolt/slabvolt/blob/main/docs/design/examples-and-sharing.md).

## Open an official example

Open the **Examples** menu or the welcome panel and pick one of the five
starter examples in `circuits/examples/` (#228):

* `led-resistor`
* `zener-regulator`
* `npn-led-switch`
* `lm358-amplifier`
* `hc08-and-gate`

These circuits use analog and logic parts and need no microcontroller firmware.
An example opens as a read-only view. Your first edit makes an unsaved copy,
which you can save as a separate circuit file; the bundled original stays
unchanged. [Your first schematic](first-schematic.md) walks through
`led-resistor`.

The same folder contains `esp32-devkit-blinky.circuit.toml` (#280), which is
not in the **Examples** menu. Open it with **Open circuit...**. Its firmware runs on the native Xtensa LX6 core, toggles GPIO2 and writes to UART0.

The ESP32-C3 firmware demos (blink, dimmer, fade, button and button IRQ) are in
`circuits/demos/`.

## Open any circuit file

Choose **Open circuit...** in the header and pick a `.circuit.toml` file. Slabvolt reads the file where it is (it never copies or changes it), looks for a `parts` folder beside it or in a folder above it (up to five levels; without one it uses the built-in parts), and finds the firmware the file names relative to the file. The schematic is drawn from the file and the simulation runs when every part's model exists.

**Recent** lists the last eight files. If a file cannot be opened, the status strip and the log console say why and name the part or file at fault, and the circuit that was running carries on. An opened circuit has no pot or push-button control yet, and the BOM panel does not cover it; run `slabvolt bom FILE` for its parts list.

## Export a pack and send the file

A **project pack** is a project folder (or a deterministic `.slabvolt` / `.zip`
archive of that folder) with a `project.toml` (`format = 1`) manifest at its
root alongside the `*.circuit.toml` file, any bundled firmware or rebuild
recipe, optional custom `parts/`, `README.md`, and user-supplied `bom.toml`.

```bash
# Pack a project folder or a single *.circuit.toml file
slabvolt pack my-project --out my-project.slabvolt

# Inspect a pack without extracting
slabvolt unpack --list my-project.slabvolt

# Unpack into a new folder (offline, no account)
slabvolt unpack my-project.slabvolt ./my-project-copy
```

Secrets, credentials, keychains, symlinks, and VCS/build folders (`.env*`,
`*.pem`, `*.key`, `*credentials*`, `*api_key*`, `.ssh/`, `.git/`, `target/`)
are never packed and are rejected if present in an archive. `slabvolt unpack`
also validates every path, CRC-32 checksum, symlink bit, and uncompressed size
limit before writing any file.

### Share-link form (CLI, desktop, and P4 web app)

A project pack can be addressed without an account using one of three forms:

- **Local path:** `./my-project.slabvolt` or `./my-project-dir`
- **Local `file://` URL:** `file:///path/to/my-project.slabvolt` (empty host or `localhost` only)
- **HTTPS URL:** `https://host/path/to/my-project.slabvolt` (for example a raw file on a git host)
- **P4 web app link:** `https://slabvolt.com/?pack=<percent-encoded-https-url>` (generate one with `slabvolt pack <project> --share-url https://host/path/to/my-project.slabvolt`)

Insecure schemes (`http://`, `ftp://`, `javascript:`, `data:`) and embedded
URL credentials (`user:pass@host`) are rejected. The CLI never downloads an
`https://` URL automatically; the P4 web app will ask for consent before
fetching a remote archive and will not forward it to any other server.

## Accounts and online sharing

You share a project by sending the folder or archive to someone else; neither of
you needs an account. Accounts and cross-device sync remain a possible future
feature. Slabvolt does not host a gallery for uploads, and project packs do not
support live collaboration.
