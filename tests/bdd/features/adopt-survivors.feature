Feature: AdoptSurvivors - adopt surviving processes after binary upgrade
  Tests for AdoptSurvivors directive: when a Type=simple service exits with
  code 0 and other processes survive in its process group, runr adopts the
  surviving process instead of restarting.

  Background:
    Given a running supervisor

  @adopt-survivors
  Scenario: Service with AdoptSurvivors adopts child after parent exits
    When I delete the artifact "/tmp/adopt-parent-pid"
    And I delete the artifact "/tmp/adopt-child-pid"
    And I add a service file "adopt-basic.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c 'echo $$ > /tmp/adopt-parent-pid; (/bin/sh -c "echo $$ > /tmp/adopt-child-pid; sleep 100") & sleep 1; exit 0'
      Restart=always
      RestartSec=1s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "adopt-basic" status should be "Running"
    And the artifact "/tmp/adopt-parent-pid" should exist with wait 5 seconds
    When I wait for 3 seconds
    Then the service "adopt-basic" status should be "Running"
    And the service "adopt-basic" restart count should be 0
    When I stop the service "adopt-basic"
    Then the service "adopt-basic" status should be "Stopped"

  @adopt-survivors
  Scenario: AdoptSurvivors=no disables adoption and triggers normal restart
    When I add a service file "adopt-disabled.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c '(sleep 100) & sleep 1; exit 0'
      AdoptSurvivors=no
      Restart=always
      RestartSec=1s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "adopt-disabled" status should be "Running"
    When I wait for 3 seconds
    Then the service "adopt-disabled" restart count should be at least 1

  @adopt-survivors
  Scenario: AdoptSurvivors does not adopt on non-zero exit
    When I add a service file "adopt-fail.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c '(sleep 100) & sleep 1; exit 1'
      Restart=always
      RestartSec=1s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "adopt-fail" status should be "Running"
    When I wait for 3 seconds
    Then the service "adopt-fail" restart count should be at least 1

  @adopt-survivors
  Scenario: AdoptSurvivors handles stop command on adopted process
    When I add a service file "adopt-stop.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c '(sleep 100) & sleep 1; exit 0'
      Autostart=yes
      KillMode=process
      """
    And I trigger a units refresh
    Then the service "adopt-stop" status should be "Running"
    When I wait for 3 seconds
    Then the service "adopt-stop" status should be "Running"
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
