# Changelog

## [Unreleased]

### Fixed

Critical:

- Graceful shutdown waits for every service for up to its own `TimeoutStopSec`. It
  used to give up after a hard-coded 15 seconds and left slow services to be
  SIGKILLed; a service in `Failed` added those 15 seconds to every shutdown.
- `daemon-reload` with an invalid unit file keeps the last loaded configuration of
  the running service. The service used to be stopped and unregistered because the
  broken file silently disappeared from the repository snapshot.
- Log retention deletes only files created by runr's own rotation. Every `*.log`
  and `*.gz` in the log directory used to count, so the service's own logs were
  removed. Two rotations within one second also no longer overwrite each other's
  archive.
- Exit statuses are no longer lost when the zombie reaper collects a child before
  its owner waits for it. This caused wrong restart decisions, `Failed` instead of
  `Stopped` after a clean exit and a false success of `systemd-run --wait`. A start
  that failed at once (a program that does not exist) could end in a panic of the
  task that started the process: the service never learned that the start had
  failed and stayed in `Starting` for good. The reaper now keeps off while a
  process is being started.
- Services without a `[Log]` section, and `Exec*` hooks, no longer block when they
  write more than the pipe buffer to stdout or stderr.

Other:

- A failed start is retried after `RestartSec` according to `Restart=` instead of
  leaving the service in `Backoff` forever or retrying it blindly every 2 seconds.
- `Backoff` no longer blocks the service actor: `stop` and shutdown are processed
  immediately, `stop` on a failed service resets it to `Stopped`.
- `OnCalendar=daily` is accepted. `Type=oneshot` does not require an explicit
  `Restart=no` any more (the policy is ignored for oneshots).
- `CapabilityBoundingSet=` keeps the listed capabilities, as documented, instead
  of dropping exactly those.
- `Restart=halt` stops the other services gracefully (each with its own
  `TimeoutStopSec`) before runr exits with code 9. An unknown exit status never
  triggers a halt.
- The release profile no longer uses `panic = "abort"`: a panicking service actor
  is marked failed instead of aborting PID 1 and with it every service.
- The syslog socket is world-writable, so services running as another user can log.
- Background jobs: non-UTF-8 output no longer kills the job, a huge `--kill-timeout`
  no longer panics, a job that exits cleanly on stop is reported as `Exited`, and
  `systemd-run --wait` exits with `128 + signal` for a job killed by a signal.
- cgroup units enable only the controllers the kernel offers; cgroup errors at
  startup are no longer fatal; the permissions of cgroup files are no longer
  changed to `0777`.
- Errors of the log sink are reported even when a `Prefix=` is configured, and a
  sink whose `current.log` cannot be re-created after a rotation recovers later.
- An unreadable `background.json` is kept aside instead of being deleted.
- `runr kill --sig int` was rejected as not supported and `--scope` was ignored.
  `int` and `term` stop the service, `hup` reloads it, and `kill` with
  `--scope main` sends SIGKILL to the main process only.
- `runr status` showed every service as `enabled`. It shows the real `Autostart`.
- `GET /services/{name}/log` without `lines` read the whole log file into memory.
  It returns the last 50 lines and never reads more than the last 16 MiB.
- The CLI waited forever for a supervisor that stopped answering. It gives up
  after 3 s (connecting), 60 s (a request) and 10 minutes (an action).
- `daemon-reload` left the actor of a removed service running. The service is
  stopped and waited for now; an actor that does not end within about twice its
  `TimeoutStopSec` is aborted and the processes of the service are killed.
  Reloads no longer run concurrently, and a change that could not be applied is
  retried by the next reload and reported.
- `enable` and `disable` wrote the unit file in place and left it empty when the
  disk was full. The new content is written next to the file and renamed over
  it, and the error says what is wrong (read-only file system, missing directory).
- `disable` had no effect on a service set up with `StartOnBoot=`: the line
  stayed `yes` and won over the new `Autostart=no`.
- `enable` and `disable` did nothing for a timer without `--now`, and
  `is-enabled` reported every timer as enabled. They set `Autostart=` in the
  `.timer` file, like for services.
- The name of a unit in an API path could contain `/` (`%2F`): a request with
  `..%2F..%2F` read and changed `*.service` files outside the units directory.
  Such a name is rejected with `400`.
- A unit file line without `=` (`Autostart no`) was ignored and the default value
  stayed in effect. It is a configuration error now.
- `Environment=` did not understand quotes: `Environment="A=one two"` set `A` to
  `"one` and dropped `two"`, and a word without `=` was ignored silently.
- An empty argument of `ExecStart` (`""`) was dropped and the arguments after it
  moved one position to the left. A backslash inside double quotes was dropped
  in front of every character: `printf '%s\n'` in `sh -c "..."` reached the
  command as `printf '%sn'`.
- `MaxMemoryRSS` compared the sum of the peak resident sizes (`VmHWM`) of all
  processes with the limit: a service that had been over it once was killed on
  the next check whatever it used by then, and shared memory was counted once per
  process (for every connection of a database). It is the memory in use right
  now, with shared memory counted once.
- A forking daemon that changed its command line (`setproctitle`) was taken for
  exited. The start time of the process tells a reused PID apart now, and
  nothing is sent to a PID that belongs to another process.
- `OnCalendar=Fri..Mon` was read as `Mon..Fri`.
- The timer history recorded a firing that found the service still running as a
  successful start. It is recorded as `skipped` (`runr timer-history` shows
  `SKIPPED`) and `last_run` is the last run that was started. An unreadable line
  of the history no longer hides the rest of it, and the file is written atomically.
- `runr start <timer>` and `runr enable <timer> --now` only set the state of a
  timer that was not scheduled (`Autostart=no`). It did not fire until the next
  `daemon-reload`; it is scheduled now.
- An `OnUnitInactiveSec` timer could stop firing: the end time of the previous
  run was cleared after the next start, and a service that exits at once had
  already recorded a new one. A start that fails is retried after the usual
  delay instead of in a tight loop.
- Finished actions and the CPU samples of processes were kept forever. A
  finished action is forgotten after an hour (10 000 at most), a CPU sample
  after a minute.
- `FileCount=` kept one archive less than configured. While an archive was being
  compressed its `.log` and `.log.gz` existed at the same time, the retention
  counted it twice and removed one archive too many on every rotation.
- A log sink returned from a write before the write had happened. The last lines
  of a service are in the log file before its exit is processed.

### Changed

- `runr kill` defaults to `--scope group`. `--state` accepts a list:
  `runr list-services --state running,failed`.
- Enabling a unit that does not exist answers `404` instead of `500`.
- The supervisor API is plain HTTP. An `https://` address is rejected instead of
  being used without encryption.
- Routine events of the lifecycle (start, stop, reload, a scheduled restart, a
  reload of the units) are logged at `info` instead of `warn`. Details of every
  spawned process are logged at `debug`.

### Added

- The project is licensed under the BSD 3-Clause License (`LICENSE`).
- Single-instance lock (`<log-dir>/runr.lock`) and binding of the HTTP port before
  any service is started.
- `POST /daemon/shutdown` stops the supervisor process after stopping the
  services; `/readyz` answers 503 while shutting down.
- Invalid unit files are reported by `runr daemon-reload` (exit code 1) and listed
  by `runr list-units`.

## [1.0.0] - 2026-05-08

### Added
- Initial open-source release of runr.
- Process supervisor for stateful containers with systemd-compatible service and timer configuration.
- HTTP API and CLI for service, timer, unit, background task, and log inspection workflows.
- Cgroup v2 support, integrated syslog/log collection, log rotation, and BDD/unit test coverage.
