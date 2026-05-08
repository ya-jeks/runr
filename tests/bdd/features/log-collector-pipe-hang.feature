Feature: Log collector does not hang when grandchild inherits pipes

  # Regression test: when a service spawns a child process and KillMode=process
  # is used, only the main process receives signals. The child inherits the
  # parent's stdout/stderr pipe FDs and keeps them open after the main process
  # is killed. Without the log collector grace period timeout, the log handle
  # await would hang forever waiting for EOF on those pipes.

  Scenario: Service stops cleanly even when child holds pipes open (KillMode=process)
    Given a running supervisor
    When I delete the artifact "/tmp/pipe-hang-child-pid"
    And I add a service file "pipe-hang-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c 'sh -c "echo \$\$ > /tmp/pipe-hang-child-pid; sleep 300" & trap "exit 0" TERM; while true; do sleep 1; done'
      KillMode=process
      TimeoutStopSec=2
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "pipe-hang-test" status should be "Running"
    And the file "/tmp/pipe-hang-child-pid" should exist
    When I save the PID from artifact "/tmp/pipe-hang-child-pid" as "orphan"
    And I stop the service "pipe-hang-test"
    Then the service "pipe-hang-test" status should be "Stopped"
    # The orphan child is still alive (KillMode=process doesn't send group signals)
    And the process with PID "orphan" should be alive
    # Cleanup orphan
    When I kill the process with PID "orphan"
