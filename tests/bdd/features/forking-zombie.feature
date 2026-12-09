Feature: Forking service zombie reaping
  Tests that forking services do not leave zombie processes, even on timeout.

  Background:
    Given a running supervisor

  Scenario: Forking service cleans up ExecStart zombie on timeout
    When I delete the file "/tmp/forking-zombie.pid"
    And I add a service file "forking-zombie.service" with:
      """
      [Service]
      Type=forking
      ExecStart=sleep 10
      PIDFile=/tmp/forking-zombie.pid
      TimeoutStartSec=1s
      Restart=no
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "forking-zombie" status should be "Failed"
    And there should be no zombie processes with command "sleep"

  Scenario: Forking service cleans up orphan processes
    When I delete the file "/tmp/forking-orphan.pid"
    And I add a service file "forking-orphan.service" with:
      """
      [Service]
      Type=forking
      ExecStart=/bin/sh -c "(sleep 1 & exit 0) & sleep 100 & echo $! > /tmp/forking-orphan.pid"
      PIDFile=/tmp/forking-orphan.pid
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "forking-orphan" status should be "Running"
    # Wait for the background subshell (sleep 1 & exit 0) to exit and become an orphan zombie
    When I wait for 3 seconds
    Then there should be no zombie processes with command "sh"
