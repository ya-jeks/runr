Feature: AdoptSurvivors - adopt surviving processes after binary upgrade
  Tests for AdoptSurvivors directive: when a Type=simple service exits with
  code 0 and other processes survive in its process group, runr adopts the
  surviving process instead of restarting.

  The supervisor finds the processes of a group in its process directory
  (`RUNR_PROC_DIR`, a mock in these tests). The parent of a scenario waits for
  a sentinel file, so that the surviving child can be listed there first.

  Background:
    Given a running supervisor

  @adopt-survivors @linux-only
  Scenario: Service with AdoptSurvivors adopts child after parent exits
    # Adoption is implemented for Linux only.
    When I delete the artifact "/tmp/adopt-basic-parent-pid"
    And I delete the artifact "/tmp/adopt-basic-child-pid"
    And I delete the artifact "/tmp/adopt-basic-parent-may-exit"
    And I add a service file "adopt-basic.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c 'echo $$ > /tmp/adopt-basic-parent-pid; (/bin/sh -c "sleep 100") & echo $! > /tmp/adopt-basic-child-pid; sleep 1; while [ ! -f /tmp/adopt-basic-parent-may-exit ]; do sleep 0.2; done; exit 0'
      Restart=always
      RestartSec=1s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "adopt-basic" status should be "Running"
    And the artifact "/tmp/adopt-basic-child-pid" should exist with wait 5 seconds
    When I save the PID from artifact "/tmp/adopt-basic-child-pid" as "child"
    And I save the PID from artifact "/tmp/adopt-basic-parent-pid" as "parent"
    # The child, as a member of the process group of the parent (its leader).
    And I write "{child} (sh) S {parent} {parent} 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 12345 0\n" to proc file "/{child}/stat"
    # Only now may the parent exit.
    When I add a file "/tmp/adopt-basic-parent-may-exit" with:
      """
      go
      """
    And I wait for 3 seconds
    Then the service "adopt-basic" status should be "Running"
    And the service "adopt-basic" restart count should be 0
    # It is the surviving child that is run now, not a new process.
    And the PID of service "adopt-basic" should equal saved "child"
    When I stop the service "adopt-basic"
    Then the service "adopt-basic" status should be "Stopped"

  @adopt-survivors
  Scenario: AdoptSurvivors=no disables adoption and triggers normal restart
    When I delete the artifact "/tmp/adopt-disabled-parent-pid"
    And I delete the artifact "/tmp/adopt-disabled-child-pid"
    And I delete the artifact "/tmp/adopt-disabled-parent-may-exit"
    And I add a service file "adopt-disabled.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c 'echo $$ > /tmp/adopt-disabled-parent-pid; (/bin/sh -c "sleep 100") & echo $! > /tmp/adopt-disabled-child-pid; sleep 1; while [ ! -f /tmp/adopt-disabled-parent-may-exit ]; do sleep 0.2; done; exit 0'
      AdoptSurvivors=no
      Restart=always
      RestartSec=1s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "adopt-disabled" status should be "Running"
    And the artifact "/tmp/adopt-disabled-child-pid" should exist with wait 5 seconds
    When I save the PID from artifact "/tmp/adopt-disabled-child-pid" as "child"
    And I save the PID from artifact "/tmp/adopt-disabled-parent-pid" as "parent"
    # The survivor is there, like in the scenario above: it must not be adopted.
    And I write "{child} (sh) S {parent} {parent} 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 12345 0\n" to proc file "/{child}/stat"
    When I add a file "/tmp/adopt-disabled-parent-may-exit" with:
      """
      go
      """
    And I wait for 3 seconds
    Then the service "adopt-disabled" restart count should be at least 1

  @adopt-survivors
  Scenario: AdoptSurvivors does not adopt on non-zero exit
    When I delete the artifact "/tmp/adopt-fail-parent-pid"
    And I delete the artifact "/tmp/adopt-fail-child-pid"
    And I delete the artifact "/tmp/adopt-fail-parent-may-exit"
    And I add a service file "adopt-fail.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c 'echo $$ > /tmp/adopt-fail-parent-pid; (/bin/sh -c "sleep 100") & echo $! > /tmp/adopt-fail-child-pid; sleep 1; while [ ! -f /tmp/adopt-fail-parent-may-exit ]; do sleep 0.2; done; exit 1'
      Restart=always
      RestartSec=1s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "adopt-fail" status should be "Running"
    And the artifact "/tmp/adopt-fail-child-pid" should exist with wait 5 seconds
    When I save the PID from artifact "/tmp/adopt-fail-child-pid" as "child"
    And I save the PID from artifact "/tmp/adopt-fail-parent-pid" as "parent"
    # The survivor is there, like in the first scenario: it must not be adopted.
    And I write "{child} (sh) S {parent} {parent} 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 12345 0\n" to proc file "/{child}/stat"
    When I add a file "/tmp/adopt-fail-parent-may-exit" with:
      """
      go
      """
    And I wait for 3 seconds
    Then the service "adopt-fail" restart count should be at least 1

  @adopt-survivors @linux-only
  Scenario: AdoptSurvivors handles stop command on adopted process
    # Adoption is implemented for Linux only.
    When I delete the artifact "/tmp/adopt-stop-parent-pid"
    And I delete the artifact "/tmp/adopt-stop-child-pid"
    And I delete the artifact "/tmp/adopt-stop-parent-may-exit"
    And I add a service file "adopt-stop.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c 'echo $$ > /tmp/adopt-stop-parent-pid; (sleep 100) & echo $! > /tmp/adopt-stop-child-pid; sleep 1; while [ ! -f /tmp/adopt-stop-parent-may-exit ]; do sleep 0.2; done; exit 0'
      Autostart=yes
      KillMode=process
      """
    And I trigger a units refresh
    Then the service "adopt-stop" status should be "Running"
    And the artifact "/tmp/adopt-stop-child-pid" should exist with wait 5 seconds
    When I save the PID from artifact "/tmp/adopt-stop-child-pid" as "child"
    And I save the PID from artifact "/tmp/adopt-stop-parent-pid" as "parent"
    And I write "{child} (sleep) S {parent} {parent} 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 12345 0\n" to proc file "/{child}/stat"
    When I add a file "/tmp/adopt-stop-parent-may-exit" with:
      """
      go
      """
    And I wait for 3 seconds
    Then the service "adopt-stop" status should be "Running"
    # It is the surviving child that is run now, not a new process.
    And the PID of service "adopt-stop" should equal saved "child"
    When I stop the service "adopt-stop"
    Then the service "adopt-stop" status should be "Stopped"

  @adopt-survivors
  Scenario: AdoptSurvivors with no survivors falls through to normal restart
    When I add a service file "adopt-no-survivors.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c 'sleep 1; exit 0'
      Restart=always
      RestartSec=1s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "adopt-no-survivors" status should be "Running"
    When I wait for 3 seconds
    Then the service "adopt-no-survivors" restart count should be at least 1
