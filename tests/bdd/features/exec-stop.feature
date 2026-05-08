Feature: Service Stop Behavior

  Scenario: Service with ExecStop leaves artifact on stop
    Given a running supervisor
    When I delete the artifact "/tmp/stop-artifact"
    And I add a service file "stop-test.service" with:
      """
      [Service]
      ExecStart=sleep 100
      ExecStop=/bin/sh -c "touch /tmp/stop-artifact"
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "stop-test" status should be "Running"
    And the artifact "/tmp/stop-artifact" should not exist
    When I stop the service "stop-test"
    Then the artifact "/tmp/stop-artifact" should exist with wait 5 seconds
    And the service "stop-test" status should be "Stopped"

  Scenario: ExecStop that hangs is killed after timeout with no zombie
    Given a running supervisor
    When I add a service file "stop-hang.service" with:
      """
      [Service]
      ExecStart=sleep 100
      ExecStop=/bin/sh -c "sleep 300"
      TimeoutStopSec=2
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "stop-hang" status should be "Running"
    When I stop the service "stop-hang"
    Then the service "stop-hang" status should be "Stopped"
    And there should be no zombie processes with command "sleep"

  Scenario: Service without ExecStop receives SIGTERM on stop
    Given a running supervisor
    When I delete the artifact "/tmp/term-artifact"
    And I add a service file "term-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "trap 'touch /tmp/term-artifact; exit 0' TERM; while true; do sleep 1; done"
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "term-test" status should be "Running"
    And the artifact "/tmp/term-artifact" should not exist
    When I stop the service "term-test"
    Then the artifact "/tmp/term-artifact" should exist with wait 5 seconds
    And the service "term-test" status should be "Stopped"
