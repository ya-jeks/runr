Feature: Restart API Signal Behavior

  Scenario: Service receives SIGTERM on restart via API
    Given a running supervisor
    When I delete the artifact "/tmp/restart-term-artifact"
    And I add a service file "restart-term-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "trap 'touch /tmp/restart-term-artifact; exit 0' TERM; while true; do sleep 1; done"
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "restart-term-test" status should be "Running"
    And the artifact "/tmp/restart-term-artifact" should not exist
    When I restart the service "restart-term-test"
    Then the artifact "/tmp/restart-term-artifact" should exist with wait 5 seconds
    And the service "restart-term-test" status should be "Running"
