# drover — usage for agents

Change state only through `drover`: it owns state (event log) and refuses anything that
breaks a rule. A refusal is final: report it, never work around it. Read-only commands are
fine: `shed account ls`, git<!--gh--> and gh<!--local--><!--/--> reads, `ls`/`cat`.
Every lane runs on the main host; other machines run only CI parts, through runners (`check_on`, a pipeline step's `on`).

## Commands
