# Tequila Behavior Model

See `TEQUILA_DEVELOPMENT_PLAN_v0.1.md` for full context.

## Import/Behavior Resolver

The boundary between Windows ABI names and Tequila's internal semantic
model. Example:

```text
USER32.dll!CreateWindowExW
             |
             v
       ABI Translation
             |
             v
        WINDOW.CREATE
```

Initial behavior vocabulary may include:

```text
MEMORY.ALLOCATE
MEMORY.PROTECT
FILE.OPEN
FILE.READ
FILE.WRITE
OBJECT.CLOSE
THREAD.CREATE
THREAD.WAIT
WINDOW.CREATE
REGISTRY.QUERY
MODULE.LOAD
```

Do not attempt to design thousands of behaviors in advance. Actual
applications should drive vocabulary growth.

## Observability

Every significant Tequila operation must produce a structured event with
at minimum:

```text
event_id
parent_event_id
timestamp
process
thread
module
caller
behavior
arguments
result
last_error/status
state_before
state_after
host_operation
duration
```

An always-on bounded in-memory flight recorder freezes and persists
relevant history on crash, anomaly, or explicit diagnostic request.
Internal telemetry is structured data; human-readable logs are renderings
of that data.

## Windows Behavioral Oracle

Formalized differential testing runs a single behavioral probe against
both Windows and Tequila:

```text
             PROBE
            /     \
           /       \
      Windows     Tequila
           \       /
            \     /
              DIFF
```

Comparisons cover more than return values: HRESULT, NTSTATUS,
GetLastError, memory mutations, handle state, filesystem side effects,
registry side effects, messages, callbacks, object lifetime, exceptions,
and relevant timing/order.

Evidence classifications:

```text
DOCUMENTED
WINDOWS_OBSERVED
MULTIPLE_WINDOWS_OBSERVED
EXISTING_TEST
INFERRED
APPLICATION_OBSERVED
```

Never silently promote inference into behavioral truth.

## Import Resolution (implemented)

`tequila-runtime`'s `Registry` is the resolver's table. A key is an ABI
symbol exactly as an import table spells it (DLL name, case-insensitive
with `.dll` implied, plus function name); a value is a named behavior, the
number of arguments the Windows function takes, and an adapter that reads
those arguments from a Win64 call, performs the behavior, and sets the
result. Several DLL names can map to one behavior. Registering a symbol
twice is a panic, not an override.

Running an image binds every import: each IAT slot is pointed at a small
generated stub that enters the handler for its behavior. Nothing is
refused up front. An import with no behavior gets a stub that records
`IMPORT.UNRESOLVED`, stops the guest with status `0xC0000139`, and makes
`run_entry_point` fail naming the DLL and function; an application that
declares many imports but calls few runs as far as what it calls exists.

Events, in order, for one run: `IMPORT.BIND` (counts, and every symbol
left unresolved), `STACK.CREATE`, `ENTRY.CALL`, then one event per import
call named for its *behavior* (not the Windows function), with the ABI
symbol, the argument values, the caller's RVA, the result and the duration,
each a child of `ENTRY.CALL`, and finally `ENTRY.RETURN`.

Handlers are safe Rust. The unsafe register discipline (Win64 requires RSI,
RDI and XMM6-XMM15 preserved, which System V does not) lives in
`tequila-abi`'s dispatcher, and a handler requests a guest exit with
`ImportCall::request_exit` rather than unwinding through guest frames.
