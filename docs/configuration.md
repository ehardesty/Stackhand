# Current configuration reference

This page describes the YAML that the current Stackhand prototype accepts.
The north-star [runtime and configuration specification](./specification/runtime-and-configuration.md) can describe later behavior that is not available yet.

Use `stackhand config validate` to check a Project without starting a Process.
Use `stackhand config show` to see the selected effective Project with environment values redacted.

## Small Project

```yaml
version: 1

processes:
  api:
    command: [pnpm, dev]
    depends_on:
      database: ready

  database:
    command: [postgres]
    ready:
      tcp: {host: 127.0.0.1, port: 5432}
```

`version` must be `1`. `processes` is a mapping from each Process name to its configuration. Unknown fields are errors.

## Project fields

```yaml
version: 1
base_profile_name: local

env_files:
  - .env
  - {path: .env.local, optional: true}

profiles:
  cloud:
    env_files: [.env.cloud]
  clean:
    env_files: []

groups:
  Infrastructure: [database, cache]
  Application: [api, worker, web]

settings:
  shell:
    program: /bin/bash
    args: [-lc]
  port_discovery: true

processes: {}
```

- `env_files` lists environment files in load order. Relative paths start from the directory that contains `stackhand.yaml`.
- `profiles.NAME.env_files` replaces the Project `env_files` list when that Project Profile is selected. An empty list loads no Project environment files. If the field is absent, the profile uses the base list.
- `settings.shell` selects the program that runs every `shell` expression. The default is `/bin/sh` with `[-c]`.
- `settings.port_discovery` shows listening TCP ports for each Process. The default is `false`.
- `processes` can be empty.

Every `env_files` list accepts a required path or a mapping with `path` and
an optional boolean `optional` (default `false`). Only a missing optional file
is skipped, including a dangling symlink. A directory at that path, malformed
assignment or invalid UTF-8 still fails validation. Restart Stackhand to pick
up a file created after launch. Keep required isolation settings in required files.

## Explain one Process

Run `stackhand config explain api [PATH] [--profile NAME] [--override FILE]`
with the same file and profile selection as launch. It validates the whole Project without
starting anything. The report names the selected Process Profile, the base
and override files, and where configured fields came from. A Process Profile
can itself be defined in either file. Lists have one source.

Environment keys show the winning file and line, inline layer or removal.
The report includes loaded and skipped files and the sources of all Project
variables, including unused declarations. It omits values and command text.
It cannot describe inherited launcher values.

## Project variables

Declare public values once. An override merges declaration fields.
Use `default: null` to drop an inherited default. Existing literal uses of
`${vars.` in supported fields must escape the prefix as `$${vars.` now.
A `from_env` declaration reads only the selected Project environment files.
An absent or empty assignment uses the default. Without a default it fails
validation. Every Project Profile must resolve all declarations.

```yaml
version: 1
env_files: [{path: ports.env, optional: true}]
variables:
  port: {from_env: API_PORT, default: 5000}
  host: localhost
processes:
  api:
    command: [server, --port, "${vars.port}"]
    ready:
      tcp: {host: "${vars.host}", port: "${vars.port}"}
  web:
    command: [web]
    environment:
      API_URL: "http://${vars.host}:${vars.port}"
```

Names use ASCII letters, digits and underscores with a letter or underscore
first. Values and defaults are strings or integers. Project variables never
read the launcher environment, Process files or inline environment. They
are public. Keep credentials out of them because command arguments, URLs
and diagnostics can reveal their values.

Use `${vars.NAME}` in direct command arguments, inline environment values,
TCP hosts and ports, HTTP URLs, and the arguments and environment of exec
checks and cleanup commands.
Programs, paths, shell expressions, log patterns and file contents stay
literal. Use `$${vars.NAME}` for a literal reference in an expanded field.
Substitution preserves argument boundaries and never interprets a value
as YAML or another reference. Unknown references and out-of-range ports
fail before startup. Expanded fields have a 1 MiB limit.

## Output history

`settings.output` controls two in-memory representations. Terminal scrollback
preserves the current Run's terminal grid. Logs keep normalized, searchable
output across Runs, including hook output. These are the defaults:

```yaml
settings:
  output:
    terminal_scrollback_bytes: 16MiB
    terminal_project_bytes: 128MiB
    per_process_history_bytes: 32MiB
    global_history_bytes: 256MiB
```

Values accept integer bytes or whole numbers with `B`, `KiB`, `MiB`, or `GiB`
suffixes. Each must be at least 1 MiB. A per-Process target cannot exceed its
corresponding Project budget. Invalid units, overflow, and unknown fields are
configuration errors. `stackhand config show` prints resolved byte values.
Local overrides merge individual settings using the normal configuration rules.
Budgets are resolved at startup; restart Stackhand after changing them.

Terminal shares are fixed before startup using every Process that can use a PTY
in any selectable profile, including idle Processes. Each reserves 1 MiB of
page/active-screen headroom. The effective per-PTY target is the smaller of
`terminal_scrollback_bytes` and the remaining Project budget divided by that
Process count. The Project budget must allow at least 2 MiB per possible PTY.
Starting another Run does not trim an existing terminal's history. Ghostty's
separate line-count limit is disabled; retention uses the byte target.

Terminal limits operate on pages. The active screen, native minimum allocation,
page rounding, geometry, and compression mean a byte target is not an exact
resident-memory cap. Native page, resident, and compressed memory are sampled
periodically for diagnostics. Incremental compression runs during idle periods.
A new Run gets a fresh terminal; its previous Run remains available in Logs
while that output is retained.

Logs evict the oldest segments within a Process. At the Project limit, the
largest current Process history is trimmed first, preserving smaller histories
such as a quiet Process's older error. Text storage is shared with readers;
evicted segments remain charged to the Project budget while a reader holds
them. Snapshots do not duplicate the whole history. New output continues to
drain even when history expires. The Logs border and a marker identify the
retained scope and loss of earlier Logs.

The Logs storage budget includes allocated text and segment record capacity.
Normalization buffers, segment indexes, bounded search results, queues, and
visible render pages also use memory. Terminal and Logs budgets are separate,
and neither describes total application RSS. There is no disk archive or
restart persistence. Increase these settings for a longer recent window; retain
application log files when complete, durable output is required.

## Process Groups

Process Groups divide the Process list into visual sections:

```yaml
groups:
  Infrastructure: [database, cache]
  Application: [api, worker, web]
```

Group and member order follow the YAML order. Each member must name a configured
Process, and a Process can belong to only one group. A group must contain at
least one Process. The name `Other` is reserved. When at least one group is
configured, Stackhand places every unlisted Process under **Other**.

Process Groups do not change startup, shutdown, Dependencies, Desired State, or
Project Profiles. A Project without `groups` keeps the flat Process list.

A local override merges `groups` by group name. A member list in the local file
replaces that group's list. Set a group to `null` to remove it, or set `groups`
to `null` to remove all Process Groups.

## Process fields

```yaml
processes:
  web:
    kind: service
    enabled: true
    autostart: true
    cwd: app/web
    env_files: [.env.web]
    environment:
      PORT: "3000"
      REMOVE_THIS_VALUE: null
    terminal:
      mode: pty
      input: focused
    success_exit_codes: [0]
    restart:
      policy: never
      backoff: 2s
      max_restarts: 5
      on_unhealthy: false
    command: [pnpm, dev]
```

Each Process must set exactly one of `command` or `shell`. The other fields are optional.
A PTY accepts keyboard input while its console has focus. Set
`terminal.input: disabled` to make a PTY read-only.

| Field | Accepted values | Default |
| --- | --- | --- |
| `kind` | `service`, `one-shot` | `service` |
| `enabled` | Boolean | `true` |
| `autostart` | Boolean | `true` |
| `cwd` | Directory path | Project directory |
| `env_files` | Paths or `{path, optional}` mappings | Empty |
| `environment` | String values or `null` | Empty |
| `terminal.mode` | `pty`, `pipe` | `pty` |
| `terminal.input` | `disabled`, `focused` | `focused` for PTY; `disabled` for pipe |
| `success_exit_codes` | Unique codes from 0 through 255 | `[0]` |
| `restart.policy` | `never`, `on_failure`, `always` | `never` |
| `restart.backoff` | Positive duration | `2s` |
| `restart.max_restarts` | Nonnegative whole number | `5` |
| `restart.on_unhealthy` | Boolean | `false` |
| `hooks.after_stop` | Bounded cleanup command | None |

A direct command is a sequence. Every item must be a string:

```yaml
command: [dotnet, run, --launch-profile, Local]
```

A shell command is a sibling field:

```yaml
shell: "source .venv/bin/activate && exec python worker.py"
```

Do not set both forms on one Process. A One-shot cannot use the `always` restart policy.

## Dependencies

`depends_on` maps a Dependency Process name to one condition:

```yaml
processes:
  api:
    command: [api]
    depends_on:
      database: ready
      prepare: completed_successfully
```

The accepted conditions are:

- `started` for a Process that has started;
- `ready` for a Service with a readiness check;
- `exited` for a One-shot that has exited;
- `completed_successfully` for a successful One-shot.

Stackhand validates every Dependency name, condition, and cycle before it starts a Process.

## Readiness and liveness

A `ready` or `liveness` block contains one `tcp`, `http`, `exec`, or `log` check:

```yaml
ready:
  http:
    url: http://127.0.0.1:8080/health
```

The scheduling defaults are:

| Field | Default |
| --- | --- |
| `initial_delay` | `0s` |
| `interval` | `2s` |
| `timeout` | `5s` |
| `success_threshold` | `1` |
| `failure_threshold` | `1` |
| `startup_timeout` | `10m` for readiness only |

`startup_timeout` is available only on `ready`. Readiness and liveness checks are available only for Services.

Use `all` for two or more checks. Scheduling fields on `all` apply to every child by default. A scheduling field on a child overrides the parent value for that child:

```yaml
liveness:
  all:
    - tcp:
        host: 127.0.0.1
        port: 8080
    - log:
        contains: heartbeat
      interval: 5s
  interval: 2s
  timeout: 500ms
```

For each scheduling field, Stackhand uses the child value, then the parent value, and then the built-in default. `startup_timeout` remains a parent-only readiness setting.

A TCP check requires a nonempty `host` and a `port` from 1 through 65535. An HTTP check accepts a plain `http://` URL. HTTPS is not supported. A log check requires a nonempty `contains` value.

An `exec` check accepts `command` or `shell`, `cwd`, `environment`, and `success_exit_codes`.

Set `restart.on_unhealthy` to `true` when a liveness failure must stop the current Run and use the restart policy.

Durations use a nonnegative whole number followed by `ms`, `s`, `m`, or `h`. Fields that require a positive duration do not accept zero.

## Profiles

A Project Profile is a Project-wide selection. It can replace the Project environment files and activate same-named Process Profiles. One `--profile NAME` option selects the initial Project Profile. The name `base` is reserved.

`base_profile_name` changes the user-visible name of the base Project Profile. It does not create a named profile or change profile selection. If it is omitted, Stackhand displays `base`. The display name must not be empty or match a named Project Profile.

A Process Profile is a named partial patch inside one Process:

```yaml
processes:
  api:
    command: [api, --local]
    profiles:
      cloud:
        command: [api, --cloud]
        environment:
          MODE: cloud
        depends_on:
          login: completed_successfully
```

A Process Profile can change only:

- `command` or `shell`;
- `cwd`;
- `env_files`;
- `environment`;
- `enabled`;
- `depends_on`.

A Process without a matching Process Profile keeps its base Process configuration. It still uses the environment files from the selected Project Profile.

A Process can use `profile` to select a fixed Process Profile:

```yaml
processes:
  worker:
    profile: cloud
    command: [worker, --local]
    profiles:
      cloud:
        command: [worker, --cloud]
```

A fixed Process Profile does not change the selected Project environment files.

A Process Profile patch replaces Process `env_files` and the complete `depends_on` mapping. It merges `environment` by variable name. A `null` environment value removes that variable from all earlier layers, including the parent environment.

## Port discovery

Port discovery is optional and is off by default. Enable it in the Project's
`stackhand.yaml` file:

```yaml
settings:
  port_discovery: true
```

The setting applies to all Processes in the Project. You can also enable it in
`stackhand.local.yaml` when port discovery is useful only on your computer.

Stackhand shows a **Ports** column when the terminal has enough space. It finds
listening TCP ports in each active Run's Process Tree. This works with tools
that select a free port at startup, such as Vite. You do not have to declare
the port in YAML.

Stackhand checks a new Run immediately. It checks every two seconds until it
finds a port. It then checks every five seconds. If all ports close, it returns
to the two-second interval.

Ports use a semicolon-separated list. Click a port to open
`http://localhost:PORT/` in the default browser. Stackhand assumes that the
port serves HTTP on localhost. It does not test the protocol or select HTTPS.

Discovery is best effort on macOS and Linux. A `~` marker means Stackhand could
not inspect all Process Tree members. A command that leaves the owned Process
Tree can also hide its port. Stackhand shows at most 32 ports for one Process
and uses `+N` for the remaining count. Windows port discovery is not available.

## Local override

When Stackhand discovers `stackhand.yaml`, it also loads `stackhand.local.yaml` from the same directory when that file exists. An explicit Project path does not load the local override.

The local file is a partial Project mapping:

```yaml
processes:
  api:
    environment:
      PORT: "3001"
```

The local file can omit `version`. If it includes `version`, the value must be `1`. Maps merge, scalar values replace, lists replace, and `null` removes a field. Environment `null` values remove individual variables.

### Choose an override

Use `--override FILE` once to select a required override instead of automatic
local discovery. The option works with a discovered or explicit base Project.

```sh
stackhand --override configs/checkout.yaml
stackhand config validate stackhand.yaml --override configs/checkout.yaml
stackhand config show --override=configs/checkout.yaml --profile dev
```

Resolve the filename from the invoking directory. Paths inside both files
remain relative to the base Project directory. The selected file must differ
from the base. A missing file fails resolution. The selected override replaces
any personal override, and Process Profiles apply after the merge.

## Launch warnings

On Unix, launching the same canonical base configuration file twice shows a duplicate
session warning in the Process list title. This advisory check uses an OS
lock in the user's temporary directory. The empty lock file can remain after exit. Separate temporary directories, an
unavailable lock or different base files can prevent detection. The warning
describes launch time and stays visible for that session. Autostart and
manual starts still work.

Before each Run, Stackhand briefly tries to bind the loopback TCP addresses
in its TCP and HTTP readiness and liveness checks. It checks both loopback
families for `localhost`. On macOS, if address reuse clears a conflict,
Stackhand also checks the wildcard address for a listener on all interfaces.
It does no DNS lookup and sends no traffic. A busy
address appears in Logs and the first busy port appears in the selected
Run header. Another service might answer a check. A recently closed socket or
an intentionally shared service may also trigger a warning. This check cannot
reserve a port, prove ownership or catch later conflicts. It has no effect
on check results or restart policy.

## Cleanup after a Run

Use `hooks.after_stop` when a Process leaves external resources to release.

```yaml
processes:
  worker:
    command: [worker, serve]
    hooks:
      after_stop:
        command: [worker, release]
        environment: {INTERACTIVE: "false"}
        timeout: 5s
        success_exit_codes: [0, 2]
```

Set exactly one of `command` and `shell`. The hook uses the original Run's
working directory and environment. Override them with a Project-relative
`cwd` and an `environment` mapping. Null entries remove inherited keys.
The default success code is 0. Process Profiles cannot change hooks.

After a successful spawn, the hook runs once following confirmed Process
Tree cleanup, including natural exits, failures, stops, restarts and
Project shutdown. A failed spawn has no hook. If Stackhand cannot confirm a tree has
stopped, it blocks replacement for safety. A cached unconfirmed outcome
can hold that Run for the rest of the session. Check the reported PIDs
before relaunching. Replacement and One-shot completion wait for the hook.
Stop and Restart do not interrupt a hook that is already running. A Service in cleanup cannot satisfy `started` or `ready`.

The timeout defaults to 10s and must be positive and at most 60s.
Stopping the hook's own Process Tree can take up to another 2s. Project
shutdown uses one shared deadline. Stackhand shortens or skips a hook to
reserve 2s for cleanup and 100ms to report the result. Write idempotent cleanup commands
that can tolerate interruption.

Hooks have closed stdin and no terminal. Output and failure diagnostics
appear between markers in the Process's bounded Logs history. A nonzero
unaccepted exit or timeout leaves the original Run outcome intact.
A hook failure or skip during Project shutdown appears in the shutdown
report and makes Stackhand exit nonzero, even when the Process itself
exited successfully.
