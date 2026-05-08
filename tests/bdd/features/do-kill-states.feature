Feature: SIGKILL (do_kill) behavior in various service states

  # Tests for fix: do_kill() now proceeds for all states except Stopped.
  # Previously, SIGKILL was silently ignored if service was in Stopping/Backoff/Failed state.

  Scenario: SIGKILL kills a running service that ignores SIGTERM
    Given a running supervisor
    When I add a service file "dokill-running.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c 'trap "" TERM; while true; do sleep 1; done'
      TimeoutStopSec=30s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "dokill-running" status should be "Running"
    # SIGKILL should bypass SIGTERM handling and kill the service immediately
    When I run "runr kill dokill-running --sig kill"
    Then the service "dokill-running" status should be "Stopped"

  Scenario: SIGKILL on a Failed service transitions it to Stopped
    # KEY TEST: With the old code, do_kill() returned Ok(()) for Failed state
    # and the service stayed in Failed. The fix makes it transition to Stopped.
    Given a running supervisor
    When I add a service file "dokill-failed.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "exit 1"
      Restart=no
      TimeoutStopSec=30s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "dokill-failed" status should be "Failed"
    When I run "runr kill dokill-failed --sig kill"
    Then the service "dokill-failed" status should be "Stopped"

  Scenario: SIGKILL stops a service in Backoff and prevents restart
    # Service crashes immediately and enters Backoff (waiting for RestartSec).
    # Kill is queued and processed after RestartSec, stopping the service permanently.
    Given a running supervisor
    When I add a service file "dokill-backoff.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "exit 1"
      Restart=always
      RestartSec=3s
      TimeoutStopSec=30s
      Autostart=yes
      """
    And I trigger a units refresh
    # Wait for the service to crash and enter Backoff
    Then the service "dokill-backoff" status should be "Backoff"
    When I run "runr kill dokill-backoff --sig kill"
    Then the service "dokill-backoff" status should be "Stopped"
    Then the service "dokill-backoff" status should be "Stopped"

  Scenario: SIGKILL on a Starting service kills it immediately
    # Service has a long ExecStartPre, so it stays in Starting state.
    # Kill should terminate it without waiting for ExecStartPre to finish.
    Given a running supervisor
    When I add a service file "dokill-starting.service" with:
      """
      [Service]
      ExecStartPre=/bin/sh -c "sleep 60"
      ExecStart=/bin/sh -c "sleep 100"
      TimeoutStopSec=30s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "dokill-starting" status should be "Starting"
    When I run "runr kill dokill-starting --sig kill"
    Then the service "dokill-starting" status should be "Stopped"
