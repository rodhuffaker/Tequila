# Tequila

Tequila is a Windows compatibility layer written in Rust. Its goal is to run Windows programs on Linux like Wine (Wine Is Not an Emulator), while building a stronger, more observable foundation for compatibility and application support.

The project is currently focused on running **RootsMagic 11 and RootsMagic 12**. RootsMagic's broad use of Win32, Delphi/FireMonkey, and Windows graphics APIs makes it a demanding real-world target for improving Tequila's general compatibility.

Tequila loads and runs Windows PE applications through its own Windows ABI and runtime, with Linux host backends. The implementation is under active development; support is still evolving, and individual features or workflows may be incomplete.

See [the architecture overview](docs/ARCHITECTURE.md) for the runtime design and current capabilities.
