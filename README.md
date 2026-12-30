<p align="center">
  <img src="docs/images/logo.png" alt="Tequila logo: a bottle labeled TEQUILA with an agave motif" width="320">
</p>

# Tequila

Tequila is a Windows compatibility layer written in Rust. Its goal is to run Windows programs on Linux like Wine (Wine Is Not an Emulator), while building a stronger, more observable foundation for compatibility and application support.

The project is currently focused on running **RootsMagic 11 and RootsMagic 12**. RootsMagic's broad use of Win32, Delphi/FireMonkey, and Windows graphics APIs makes it a demanding real-world target for improving Tequila's general compatibility.

Tequila loads and runs Windows PE applications through its own Windows ABI and runtime, with Linux host backends. The implementation is under active development; support is still evolving, and individual features or workflows may be incomplete.

See [the architecture overview](docs/ARCHITECTURE.md) for the runtime design and current capabilities.

## Install

Download the `tequila_<version>_amd64.deb` package from the [GitHub Releases](https://github.com/rodhuffaker/Tequila/releases) page, then install it with:

```sh
sudo apt install ./tequila_<version>_amd64.deb
```

The current Debian package targets 64-bit Linux systems and installs the `tequila` command in `/usr/bin`.
