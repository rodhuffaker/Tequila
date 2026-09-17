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
