# drover — usage for agents

Change state only through `drover`: it owns state (event log) and refuses anything that
breaks a rule. A refusal is final: report it, never work around it. Read-only commands are
fine: `shed account ls`, git and gh reads, `ls`/`cat`.

## Commands
