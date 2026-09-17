# Tequila Development Plan v0.1

## Mission

**Tequila** is a Rust-first, x86-64 Windows application runtime.

Tequila does not attempt to recreate a Windows installation or reproduce
Wine's architecture. It executes Windows application code while
providing the observable Windows behaviors those applications require.

Its long-term differentiator is **Dynamic Compatibility Discovery
(DCD)**: detecting compatibility failures, investigating them using
accumulated compatibility knowledge and real-Windows experiments,
identifying the underlying behavioral difference, implementing that
behavior generically, validating it, and retaining the resulting
knowledge permanently.

------------------------------------------------------------------------

## 1. Project Constitution

These rules are architectural invariants.

> **Tequila executes Windows code. It implements Windows behavior.**

> **Do not recreate Windows. Materialize Windows behavior on demand.**

> **Existing compatibility projects are research material, not Tequila's
> architecture. Extract behavioral knowledge; do not inherit
> architectural baggage.**

> **An application-specific workaround is evidence of an undiscovered
> behavioral requirement, not a satisfactory final implementation.**

> **If Tequila cannot explain what it did, its instrumentation is
> incomplete.**

> **Observable behavior on real Windows is the ultimate compatibility
> reference.**

> **Windows paths are a namespace, not a filesystem layout.**

> **The Windows registry is an interface, not necessarily Tequila's
> storage architecture.**

> **Applications are installed as applications, not miniature fake
> Windows installations.**

> **Compatibility differences are behavioral metadata, not separate
> environments.**

> **Known behavior executes deterministically. AI is a development and
> discovery mechanism, not part of the normal execution path.**

### Initial Scope

-   Host: Linux x86-64
-   Guest ABI: Windows x86-64
-   Executable format: PE32+
-   Primary implementation language: Rust
-   32-bit Windows applications: out of scope initially
-   WOW64: out of scope
-   Win16/DOS/NE: out of scope
-   Windows 9x compatibility: not a goal
-   Windows kernel drivers: out of scope initially
-   Linux is the first host, not part of Tequila's identity
-   DivergentOS is a future host backend

There are no Wine-style prefixes, fake Windows installations, mandatory
DLL overrides, renderer profiles, or user-selectable Windows versions in
the fundamental architecture.

------------------------------------------------------------------------

# 2. Architectural Model

The intended execution path is:

``` text
Windows EXE / application DLL
             |
             v
       PE32+ Loader
             |
             v
       Windows ABI Surface
             |
             v
    Behavior Normalization
             |
             v
    Tequila Semantic Runtime
             |
             v
        Host Interface
          /       \
         /         \
      Linux      DivergentOS
```

Application and vendor DLLs are executable foreign PE modules and are
loaded and executed similarly to EXEs.

Windows system DLL names and exports are primarily foreign ABI/interface
identifiers. Internally Tequila should normalize those calls into
semantic behaviors rather than reproduce Windows' DLL architecture
merely because Windows exposes the behavior through DLLs.

Example:

``` text
KERNEL32.dll!CreateFileW
             |
             v
       Win32 ABI Adapter
             |
             v
          FILE.OPEN
             |
             v
     Tequila File Behavior
             |
             v
       Linux Host Backend
```

------------------------------------------------------------------------

# 3. Development Philosophy

Tequila grows from actual application demand rather than attempting to
implement the complete historical Windows API surface in advance.

The basic development loop is:

``` text
RUN
 |
 v
OBSERVE
 |
 v
DETECT BEHAVIORAL DIFFERENCE
 |
 v
ISOLATE
 |
 v
FORM HYPOTHESIS
 |
 v
GENERATE / SELECT FIX
 |
 v
RETRY
 |
 v
VALIDATE AGAINST WINDOWS
 |
 v
GENERALIZE
 |
 v
REGRESSION TEST
 |
 v
LEARN
 |
 v
CONTINUE
```

Compatibility is measured by **observable behavior**, not by API-count
metrics.

------------------------------------------------------------------------

# 4. Phase 0 --- Repository and Laboratory

## Objective

Create a development environment capable of building Tequila, analyzing
arbitrary PE files, researching existing compatibility work, compiling
Windows probes, and executing repeatable experiments against real
Windows.

## Suggested Repository

``` text
tequila/
├── crates/
│   ├── tequila-pe
│   ├── tequila-abi
│   ├── tequila-loader
│   ├── tequila-runtime
│   ├── tequila-objects
│   ├── tequila-memory
│   ├── tequila-host
│   ├── tequila-host-linux
│   ├── tequila-observe
│   └── tequila-cli
│
├── lab/
│   ├── probes/
│   ├── oracle/
│   ├── research/
│   └── corpus/
│
├── tests/
│   ├── pe/
│   ├── abi/
│   ├── behavior/
│   ├── differential/
│   └── applications/
│
├── docs/
│   ├── CONSTITUTION.md
│   ├── ARCHITECTURE.md
│   ├── BEHAVIOR_MODEL.md
│   └── DCD.md
│
└── tools/
```

Do not create empty abstraction layers simply because they appear in
this plan. Split components when their boundaries become real.

## Existing Development/Research Tools

Prefer mature existing tools rather than rebuilding generic
reverse-engineering infrastructure:

-   Rust / Cargo
-   LLVM tools
-   MinGW-w64
-   Ghidra
-   GDB
-   strace
-   perf
-   Rizin / Cutter
-   Detect It Easy
-   Python
-   LIEF / pefile
-   Git

Maintain clean Windows 10 and Windows 11 x64 VMs with snapshots as
behavioral reference environments.

## Research Corpus

Index and make searchable:

-   Wine
-   Wine Staging
-   Wine tests
-   ReactOS
-   ReactOS tests
-   Proton
-   DXVK
-   vkd3d-proton
-   Winetricks
-   umu
-   relevant compatibility databases and bug histories
-   Microsoft documentation

The AI agent may study these systems to extract behavioral knowledge.

It must not assume their architecture is Tequila's architecture.

Track provenance and licensing whenever source material influences
implementation.

## Exit Criteria

The development agent can:

1.  Search the research corpus.
2.  Inspect arbitrary PE32+ executables and DLLs.
3.  Compile x86-64 Windows behavioral probes from Linux.
4.  Execute those probes on reference Windows VMs.
5.  Preserve machine-readable experimental results.
6.  Trace every conclusion back to evidence.

------------------------------------------------------------------------

# 5. Phase 1 --- Observability Foundation

Observability begins before substantial runtime development.

Every significant Tequila operation must produce a structured event.

Minimum event information:

``` text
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

Implement an always-on bounded in-memory flight recorder.

On crash, anomaly, or explicit diagnostic request, freeze and persist
the relevant history.

Initial commands should eventually include:

``` text
tequila run foo.exe
tequila trace foo.exe
tequila explain <event-id>
tequila diagnose foo.exe
```

Internal telemetry should be structured data. Human-readable logs are
renderings of that data.

## Exit Criteria

Every later milestone can be investigated through Tequila telemetry
without relying exclusively on GDB, printf debugging, or unstructured
logs.

------------------------------------------------------------------------

# 6. Phase 2 --- PE32+ Understanding

Implement Tequila's PE parser.

Support:

-   DOS header
-   PE signature
-   COFF header
-   PE32+ optional header
-   sections
-   data directories
-   imports
-   exports
-   resources
-   relocations
-   TLS metadata
-   exception/unwind metadata

Provide:

``` text
tequila inspect foo.exe
```

Validate Tequila's interpretation against LLVM, Ghidra, LIEF, and other
independent tools.

Include malformed and truncated PE tests from the beginning.

## Exit Criteria

Tequila correctly describes a representative corpus of PE32+ EXEs and
DLLs and agrees with independent tooling.

------------------------------------------------------------------------

# 7. Phase 3 --- PE Execution

Implement:

-   image mapping
-   section protections
-   image base handling
-   base relocations
-   stack creation
-   entry-point transfer
-   application DLL mapping
-   recursive imports
-   TLS initialization

Start with deliberately tiny MinGW-generated PE64 programs.

The first executable may simply return a known value.

The important fact is that Windows x86-64 machine code executes under
Tequila without Wine.

## Exit Criteria

An independently compiled PE32+ executable maps, relocates, executes its
entry point, and exits predictably for repeated runs.

------------------------------------------------------------------------

# 8. Phase 4 --- Win64 ABI Boundary

Implement and aggressively test:

-   Microsoft x64 calling convention
-   register arguments
-   stack arguments
-   shadow space
-   stack alignment
-   structures and unions
-   return values
-   floating-point arguments/results
-   callbacks
-   function pointers
-   TLS
-   unwind metadata
-   foundations for SEH

### Unsafe Rule

Unsafe Rust is expected at foreign ABI, executable-memory, and raw
foreign-memory boundaries.

Convert foreign values into strongly typed safe Tequila representations
as early as practical.

Unsafe implementation details must not spread throughout the behavioral
runtime.

## Exit Criteria

A dedicated ABI torture suite produces results matching Windows.

------------------------------------------------------------------------

# 9. Phase 5 --- Import and Behavior Resolver

Create the boundary between Windows ABI names and Tequila's internal
semantic model.

Example:

``` text
USER32.dll!CreateWindowExW
             |
             v
       ABI Translation
             |
             v
        WINDOW.CREATE
```

Initial behavior vocabulary may include:

``` text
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

Do not attempt to design thousands of behaviors in advance.

Actual applications should drive vocabulary growth.

## Exit Criteria

Imported Windows functions can invoke typed Tequila behaviors and return
correct Win64 ABI results.

------------------------------------------------------------------------

# 10. Phase 6 --- Core Runtime

Implement foundational semantics approximately in this order:

1.  virtual memory
2.  heaps
3.  handles
4.  objects
5.  process state
6.  threads
7.  TLS
8.  synchronization
9.  events
10. mutexes
11. semaphores
12. waits
13. timers/time
14. environment
15. command line
16. Windows error/status semantics
17. Unicode conversion

For behavioral research, use:

1.  real Windows observation
2.  Microsoft documentation
3.  Wine tests
4.  ReactOS tests
5.  Wine / ReactOS implementations
6.  Proton and related compatibility work
7.  compatibility bug histories

Existing implementations are evidence, not unquestioned truth.

## Exit Criteria

A growing set of independently developed console PE64 applications
execute correctly.

------------------------------------------------------------------------

# 11. Phase 7 --- Host Abstraction

The behavioral core must not directly depend upon Linux syscalls.

Define host capabilities as actual requirements emerge.

Eventually these will include:

-   memory
-   threads
-   time
-   filesystem
-   networking
-   display
-   input
-   graphics
-   devices

Initial implementation:

``` text
Tequila Runtime
      |
      v
Tequila Host API
      |
      v
tequila-host-linux
```

Future:

``` text
Tequila Runtime
      |
      v
Tequila Host API
     / \
    /   \
 Linux  DivergentOS
```

Do not prematurely design the complete DivergentOS interface.

## Exit Criteria

Core behavioral code remains host-neutral while Linux-specific
operations are isolated behind the host boundary.

------------------------------------------------------------------------

# 12. Phase 8 --- Filesystem Namespace

Windows paths are a namespace, not a required physical filesystem
layout.

An application may see:

``` text
C:\Program Files\Foo\data.dat
```

while Tequila resolves that name to native host storage.

Implement as demanded:

-   drive namespace
-   Windows path parsing
-   current directories
-   relative paths
-   case behavior
-   create/open dispositions
-   sharing semantics
-   file metadata
-   directories
-   temporary files
-   special folders

Do not construct a complete fake C: drive merely because Wine does.

## Exit Criteria

Filesystem behavioral probes match Windows and real applications can
persist and retrieve data correctly.

------------------------------------------------------------------------

# 13. Phase 9 --- Registry Interface

Expose the Windows registry namespace without recreating an enormous
Windows registry.

Begin with an effectively empty logical registry.

Support application-demanded access to:

``` text
HKLM
HKCU
HKCR
...
```

Values may originate from:

-   persistent application-created state
-   Tequila compatibility state
-   dynamically derived host information
-   explicitly implemented Windows behavioral values

For example, a shell-folder registry query may resolve directly to the
user's native Documents location rather than require a static copied
registry entry.

Unknown registry queries are diagnostic evidence.

## Exit Criteria

Registry probes and selected configuration-heavy applications operate
without a copied Windows registry.

------------------------------------------------------------------------

# 14. Phase 10 --- Basic GUI

Implement enough Windows GUI behavior for meaningful native
applications:

-   window classes
-   window creation/destruction
-   message queues
-   message dispatch
-   focus
-   activation
-   keyboard
-   mouse
-   painting
-   basic GDI
-   fonts/text
-   menus
-   clipboard
-   dialogs
-   standard controls

Start with purpose-built tiny GUI applications.

Then use simple real Windows applications as integration tests.

Notepad-class applications are qualification specimens, not product
goals.

## Exit Criteria

Selected simple independently developed Win32 GUI applications function
correctly.

------------------------------------------------------------------------

# 15. Phase 11 --- Windows Behavioral Oracle

Formalize differential testing.

A single behavioral probe runs against both systems:

``` text
             PROBE
            /     \
           /       \
      Windows     Tequila
           \       /
            \     /
              DIFF
```

Compare more than return values:

-   HRESULT
-   NTSTATUS
-   GetLastError
-   memory mutations
-   handle state
-   filesystem side effects
-   registry side effects
-   messages
-   callbacks
-   object lifetime
-   exceptions
-   relevant timing/order

Every Windows result records:

-   Windows version/build
-   architecture
-   probe version/hash
-   inputs
-   environment
-   result
-   timestamp

Evidence classifications:

``` text
DOCUMENTED
WINDOWS_OBSERVED
MULTIPLE_WINDOWS_OBSERVED
EXISTING_TEST
INFERRED
APPLICATION_OBSERVED
```

Never silently promote inference into behavioral truth.

## Exit Criteria

Windows-vs-Tequila behavioral conformance testing runs automatically and
can participate in CI.

------------------------------------------------------------------------

# 16. Phase 12 --- Application Qualification Ladder

Build an intentionally diverse application corpus.

Applications should be selected because they expand behavioral coverage.

Examples:

``` text
App A -> basic Win32
App B -> filesystem/path behavior
App C -> registry/configuration
App D -> multithreading/synchronization
App E -> COM
App F -> networking
App G -> multimedia
App H -> graphics
App I -> D3D11/DXGI
App J -> .NET
```

For each application record:

-   exact application version
-   hashes of executable components
-   behavioral coverage
-   known limitations
-   qualification procedure
-   expected outputs
-   regression tests

Application count by itself is not a meaningful compatibility metric.

## Exit Criteria

Tequila executes a meaningful variety of independently developed Windows
applications.

------------------------------------------------------------------------

# 17. Phase 13 --- Compatibility Challenge Suite

Deliberately collect applications with documented or reproducible Wine
compatibility problems.

Classify failures:

-   startup failure
-   crash
-   installer failure
-   UI corruption
-   flashing/flickering
-   input failure
-   COM failure
-   filesystem issue
-   graphics corruption
-   device issue
-   timing/race
-   behavioral mismatch despite successful API calls

The goal is not merely:

``` text
Wine:    broken
Tequila: works
```

The desired result is:

``` text
Application exposes failure
            |
            v
Underlying Windows behavior identified
            |
            v
Generic Tequila behavior corrected
            |
            v
Application works
            |
            v
Other applications remain compatible
```

RootsMagic is a strong substantial challenge target once Tequila has
sufficient GUI and graphics infrastructure because it exercises
Delphi/FireMonkey, Win32, DXGI, D3D11, D2D, DirectWrite, and other
behavior that has already exposed difficult Wine compatibility problems.

## Exit Criteria

At least one documented Wine-problem application works because Tequila
implemented a generalized behavioral correction rather than an
application-name-specific hack.

------------------------------------------------------------------------

# 18. Phase 14 --- Dynamic Compatibility Discovery (DCD) v1

DCD is Tequila's automated compatibility investigation system.

It must recognize more than missing APIs.

Failure classes include:

``` text
MISSING
INCORRECT
SEQUENCING
STATE
TIMING
LIFETIME
SIDE_EFFECT
HOST_MISMATCH
EMERGENT
```

DCD workflow:

``` text
Failure / anomaly
        |
        v
Freeze flight recorder
        |
        v
Identify suspicious behavioral region
        |
        v
Retrieve Tequila knowledge
        |
        v
Research external compatibility knowledge
        |
        v
Form hypotheses
        |
        v
Generate targeted experiment
        |
        v
Run on Windows
        |
        v
Run on Tequila
        |
        v
Differential analysis
        |
        v
Candidate implementation
        |
        v
Target application test
        |
        v
Global regression suite
        |
        v
Generalize
        |
        v
Promote verified behavior
```

Initially, DCD proposes changes rather than autonomously promoting them.

## Exit Criteria

DCD takes at least one genuine application compatibility failure from
initial observation through experimentally validated candidate
correction.

------------------------------------------------------------------------

# 19. Phase 15 --- Persistent Development Knowledge

The local AI model itself does not need to retrain continuously.

Tequila Lab accumulates persistent external knowledge.

Maintain four broad categories:

``` text
Tequila Knowledge
├── Compatibility Research
├── Development Experience
├── Verified Behavioral Truth
└── Project / Architecture History
```

Example behavioral record:

``` text
Behavior:
    WINDOW.ACTIVATION.017

Original symptom:
    Application window repeatedly disappeared.

Evidence:
    Windows probe #827
    Wine test ...
    ReactOS test ...
    Tequila investigation #93

Root cause:
    ...

Implementation:
    ...

Regression tests:
    ...

Applications verified:
    ...

Confidence:
    VERIFIED
```

Preserve failed hypotheses as well as successful ones where useful;
rediscovering disproven theories wastes time.

Because knowledge is external to the model, a future superior local
model can inherit years of Tequila development knowledge immediately.

## Exit Criteria

Previous investigations are automatically retrievable and measurably
accelerate new investigations.

------------------------------------------------------------------------

# 20. Phase 16 --- DCD Promotion System

Candidate discoveries must not automatically become global truth.

A candidate behavior must pass:

1.  target application
2.  targeted behavioral probe
3.  Windows comparison
4.  existing behavior regression suite
5.  application regression suite
6.  negative tests

Prefer generalized behavior.

Track application-specific exceptions explicitly.

Example health metric:

``` text
Verified behaviors:       12,841
Application exceptions:       19
```

Rapid growth in application-specific exceptions indicates that DCD is
accumulating hacks rather than discovering underlying Windows behavior.

## Exit Criteria

Validated discoveries can safely move from experimental DCD output into
deterministic production runtime behavior.

------------------------------------------------------------------------

# 21. Phase 17 --- Complex Subsystem Expansion

Implement complex Windows subsystems only as actual application demand
requires them.

Likely areas include:

-   COM/OLE
-   shell integration
-   services
-   RPC
-   networking
-   audio
-   multimedia
-   DirectWrite
-   Direct2D
-   DXGI
-   D3D11
-   possibly D3D12
-   .NET interaction
-   printing
-   USB/device APIs
-   storage APIs

Avoid historical compatibility work solely because Windows once
supported something.

The rule is:

> **Implement behaviors demanded by relevant modern x86-64 Windows
> applications.**

------------------------------------------------------------------------

# 22. Phase 18 --- Application Installation Model

Eventually support:

``` text
tequila install Setup.exe
```

An installer may believe it writes:

``` text
C:\Program Files\Whatever
HKLM\...
HKCU\...
```

Tequila records logical application state and maps it into native host
storage.

Conceptually:

``` text
Application
├── files
├── user state
├── virtual path mappings
├── registry state
├── COM registrations
├── shared component references
└── compatibility metadata
```

Shared components should be deduplicated/content-addressed where
practical.

Incompatible versions can be resolved process-locally without requiring
separate fake Windows installations.

------------------------------------------------------------------------

# 23. Phase 19 --- Hardening

Before broad compatibility claims, implement extensive hardening:

-   malformed PE fuzzing
-   ABI fuzzing
-   hostile pointer handling
-   memory corruption containment
-   crash isolation
-   resource exhaustion handling
-   concurrency stress
-   deadlock detection/investigation
-   filesystem safety
-   raw-device restrictions
-   security boundary review
-   behavioral fuzzing

Foreign Windows applications are untrusted code.

------------------------------------------------------------------------

# 24. Phase 20 --- Performance

Correctness comes before optimization, but performance telemetry exists
from the beginning.

Profile:

-   ABI transition overhead
-   behavior dispatch
-   handle/object lookup
-   filesystem namespace translation
-   message dispatch
-   memory allocation
-   graphics
-   tracing
-   metadata lookup

Known behavior should execute cheaply.

Normal execution must not require AI, RAG, source-code research, or a
Windows oracle.

``` text
Known Application
       |
       v
Tequila Runtime
       |
       v
Deterministic Known Behavior
```

AI belongs primarily to Tequila Lab and DCD.

------------------------------------------------------------------------

# 25. Phase 21 --- DivergentOS Backend

Only begin the DivergentOS backend after the host abstraction has been
proven by real Tequila development.

Implement:

``` text
tequila-host-divergent
```

The same Tequila behavioral runtime should operate above either Linux or
DivergentOS.

If Linux repeatedly requires awkward translation for an important
Windows semantic, evaluate whether DivergentOS should expose an
appropriate native primitive.

Desired eventual path:

``` text
Windows Application
        |
        v
Tequila Windows ABI
        |
        v
Tequila Behavioral Runtime
        |
        v
DivergentOS Native Primitive
```

Do not fork Tequila into separate Linux and DivergentOS compatibility
implementations.

------------------------------------------------------------------------

# 26. First Implementation Campaign

Do not hand the complete long-term roadmap to an AI agent and ask it to
implement Tequila.

Begin with a tightly qualified first campaign.

## Campaign 1 Milestones

``` text
TQ0   Repository + Constitution
TQ1   Structured Observability
TQ2   PE32+ Parser
TQ3   PE Inspection
TQ4   Image Mapping
TQ5   Relocations
TQ6   Win64 ABI Trampoline
TQ7   Entry-Point Execution
TQ8   Import Parser
TQ9   Import -> Behavior Resolver
TQ10  First Tequila Behavior
TQ11  Tiny Independently Compiled PE Executes
TQ12  Windows/Tequila Behavioral Comparison
TQ13  Application DLL Loading
TQ14  Memory/Heap Foundation
TQ15  Handles/Object Foundation
TQ16  File Behavior Foundation
TQ17  Thread/Wait Foundation
TQ18  First Useful Console Application
```

## Campaign 1 Final Qualification

A Windows x86-64 executable built independently of Tequila must:

1.  Load under Linux without Wine.
2.  Map its PE image correctly.
3.  Apply required relocations.
4.  Execute real Windows x86-64 machine code.
5.  Resolve supported Windows imports through Tequila's behavioral
    runtime.
6.  Exercise multiple Tequila behaviors.
7.  Perform observable useful work.
8.  Exit correctly.
9.  Produce a complete structured causal trace.
10. Match relevant observable behavior when the same executable runs on
    real Windows.
11. Repeat successfully across a meaningful clean-run qualification set.
12. Fail safely and diagnostically for deliberately
    malformed/unsupported cases.

After Campaign 1, perform a deliberate architecture audit before
beginning major GUI work.

The audit must answer:

-   Has Linux-specific behavior leaked into the core?
-   Are Windows DLL names becoming Tequila's internal architecture?
-   Are application-specific hacks appearing?
-   Is unsafe Rust escaping the ABI/memory boundary?
-   Can every important runtime decision be explained through telemetry?
-   Can behavior be compared experimentally against Windows?
-   Is the behavioral vocabulary proving useful?
-   Are we accidentally rebuilding Wine's architecture in Rust?

If the answer to the last question is yes, correct the architecture
before proceeding.

------------------------------------------------------------------------

# 27. Subsequent Campaigns

## Campaign 2 --- Environment and GUI

Focus on:

-   filesystem namespace
-   registry
-   process environment
-   USER/windowing
-   messages
-   input
-   GDI/text
-   menus/dialogs
-   standard controls
-   simple real GUI applications

## Campaign 3 --- Conformance and Application Breadth

Focus on:

-   Windows behavioral oracle automation
-   differential testing
-   broader application corpus
-   COM
-   networking
-   more sophisticated threading
-   installers
-   application qualification CI

## Campaign 4 --- Compatibility Challenges

Begin intentionally attacking applications with known Wine compatibility
problems.

Manually execute the full discovery process repeatedly:

``` text
observe
-> isolate
-> research
-> hypothesize
-> probe Windows
-> compare
-> implement
-> validate
-> generalize
-> regress
```

Do this enough times to understand the actual workflow before automating
it.

## Campaign 5 --- Dynamic Compatibility Discovery

Automate the proven investigation process.

DCD is not a magical feature added at the end. The behavioral model,
structured observability, Windows oracle, research corpus, provenance
system, and regression framework created in earlier campaigns are the
machinery that makes DCD possible.

------------------------------------------------------------------------

# 28. Success Criteria

Tequila should not measure success primarily by the number of Windows
APIs implemented.

Track metrics such as:

``` text
Windows-verified behaviors
Behavioral regression tests
Qualified applications
Challenge applications corrected
DCD discoveries
Cross-application generalizations
Application-specific exceptions
Windows/Tequila differential failures
Behavior coverage by subsystem
Regression rate
Diagnostic/explanation coverage
```

The most important compatibility test remains simple:

> **Does the Windows application observe the behavior it would observe
> on Windows?**

The most important DCD test is stronger:

> **When it does not, can Tequila systematically determine why,
> experimentally establish the missing behavior, implement it generally,
> prove the correction, and retain that knowledge?**

If the answer eventually becomes yes, Tequila is no longer merely
another compatibility implementation. It is a system capable of
**Dynamic Compatibility Discovery**.
