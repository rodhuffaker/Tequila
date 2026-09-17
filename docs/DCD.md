# Dynamic Compatibility Discovery (DCD)

See `TEQUILA_DEVELOPMENT_PLAN_v0.1.md` for full context (Phases 14 and 16).

DCD is Tequila's automated compatibility investigation system. It must
recognize more than missing APIs. Failure classes include:

```text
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

## Workflow

```text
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

## Promotion Gate

A candidate behavior must pass before becoming deterministic production
behavior:

1. target application
2. targeted behavioral probe
3. Windows comparison
4. existing behavior regression suite
5. application regression suite
6. negative tests

Prefer generalized behavior. Track application-specific exceptions
explicitly. Rapid growth in application-specific exceptions indicates
DCD is accumulating hacks rather than discovering underlying Windows
behavior.

## Persistent Knowledge

```text
Tequila Knowledge
├── Compatibility Research
├── Development Experience
├── Verified Behavioral Truth
└── Project / Architecture History
```

Preserve failed hypotheses as well as successful ones where useful;
rediscovering disproven theories wastes time. Knowledge is external to
the model, so a future superior local model can inherit years of Tequila
development knowledge immediately.
