# Official examples and sharing a project

This page previews the planned gallery and the file-based project pack. It does
not work yet. The design is in
[`docs/design/examples-and-sharing.md`](https://github.com/slabvolt/slabvolt/blob/main/docs/design/examples-and-sharing.md).
Circuit files (E4) are on `main`; the parts library on the circuit (E6) and the
gallery itself still have to land. For what you can do **today**, use the bundled
demos in the desktop app, or `slabvolt run` on a circuit file; see
[Your first schematic](first-schematic.md#what-works-today).

## Open an official example

*Needs E4 (done), E6, and the P3 gallery.*

On the load screen, or under File → Examples, pick a project: title, chip, a
short description, and a beginner or intermediate mark. Slabvolt copies it into
a folder you own and opens it, so the original stays unchanged. Each example
has a README that says what the circuit does, how to rebuild the firmware, and
what to try next.

Release 0.2 aims for at least five official examples, including the blink,
button, dimmer and fade circuits you can already run as built-in demos, plus
one slightly richer board.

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

## What this is not

Sharing does not wait on a cloud account. Accounts and cross-device sync stay a
parked future idea. There is no Slabvolt-hosted gallery to upload to, and
packs are not a live multi-user session.
