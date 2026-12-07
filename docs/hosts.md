# Hosts: the main host, and CI machines (#157, #1691)

Every lane runs on the **main host**: drover, the board (`drover serve`), the event log and every agent (owner,
2026-11-24, `docs/architecture/main-host-only/`). Other machines run only CI parts, through runners (`check_on`,
a pipeline step's `on`: `docs/config/check-on.md`); sections on lanes elsewhere describe code #1691 removes.

Each section is a file in docs/hosts/.
