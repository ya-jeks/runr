Feature: Service Reload Behavior

  Scenario: Service with ExecReload leaves artifact on reload
    Given a running supervisor
    When I delete the artifact "/tmp/reload-artifact"
    And I add a service file "reload-test.service" with:
      """
      [Service]
      ExecStart=sleep 100
      ExecReload=/bin/sh -c "touch /tmp/reload-artifact"
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "reload-test" status should be "Running"
    And the artifact "/tmp/reload-artifact" should not exist
    When I reload the service "reload-test"
    Then the artifact "/tmp/reload-artifact" should exist with wait 5 seconds
    And the service "reload-test" status should be "Running"

  Scenario: Service without ExecReload receives SIGHUP on reload
    Given a running supervisor
    When I delete the artifact "/tmp/hup-artifact"
    And I add a service file "hup-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "trap 'touch /tmp/hup-artifact' HUP; while true; do sleep 1; done"
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "hup-test" status should be "Running"
    And the artifact "/tmp/hup-artifact" should not exist
    When I reload the service "hup-test"
    Then the artifact "/tmp/hup-artifact" should exist with wait 5 seconds
    And the service "hup-test" status should be "Running"
