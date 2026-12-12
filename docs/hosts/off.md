# Turn a host off

`drover hosts off <name>` sets `enabled = false` in fleet.toml and logs `host-off` with `by`. `hosts on` undoes it,
logging `host-on`.

An off host gets no new lanes (`NO_HOST: no enabled host`), and its running lanes finish there. `GET /api/v1/host` shows such a host grey.
