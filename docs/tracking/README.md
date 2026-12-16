# Movie Party — Master Tracking System

Created by batch M0A (2026-12-09). Start here for "where are we". Active
development branch since M27A (2026-12-16): `main`; `integration/m0a-baseline`
is the historical baseline branch.

| Document | Question it answers |
|---|---|
| [REQUIREMENTS_LEDGER.md](REQUIREMENTS_LEDGER.md) | The authoritative requirement-by-requirement record: entry point, implementation, side effect, tests, physical evidence, status and the M16–M22 batch that owns what is left. |
| [MASTER_ROADMAP.md](MASTER_ROADMAP.md) | What is the milestone ladder (M0–M11), where are we, what is next, why this baseline? |
| [ISSUE_REGISTER.md](ISSUE_REGISTER.md) | Every known bug/security finding/product decision, with stable ids (MP-###), severity, evidence and acceptance tests. |
| [FEATURE_COMPLETENESS_MATRIX.md](FEATURE_COMPLETENESS_MATRIX.md) | Which features are implemented — and at what evidence level. |
| [COMPATIBILITY_MATRIX.md](COMPATIBILITY_MATRIX.md) | Which browsers and providers are actually supported (and the explicit no-universal-compatibility statement). |
| [PHYSICAL_VALIDATION_MATRIX.md](PHYSICAL_VALIDATION_MATRIX.md) | Everything only real devices/accounts can prove, and how to run it. |
| [../security/M16B_THREAT_MODEL.md](../security/M16B_THREAT_MODEL.md) | Assets, trust boundaries, the controls on each entry point, what M16B reproduced and fixed, and the residual-risk register. |

## Working rules

1. Every issue gets the next free `MP-###` id and lives in the register until
   its acceptance test passes; statuses use the five evidence classes from the
   roadmap.
2. ADRs live in `docs/architecture/adr/`; any change to the locked decisions
   (PRD §114) needs one before code changes.
3. Batch reports (`BATCH*_REPORT.md`, root) are historical records — never edit
   them after the fact; new findings get new register entries instead.
4. The checklists under `docs/` (`ONBOARDING_MANUAL_CHECKLIST.md`,
   `PROVIDER_VERIFICATION_CHECKLIST.md`) remain the row-level sources; the
   physical matrix summarizes them.
