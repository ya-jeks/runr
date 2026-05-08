Feature: Restart policy enforcement
  @issue-restart-no
  Scenario: Service with Restart=no should not be automatically restarted by Failed monitor
    Given a running supervisor
    And a service "restart-no-fail.service" with config:
      """
      [Service]
      Type=oneshot
      ExecStart=/non/existent/path
      Restart=no
      Autostart=no
      """
    And I trigger a units refresh
    When I start the service "restart-no-fail"
    Then the service "restart-no-fail" status should be "Failed"
    And I wait for 3 seconds
    Then the service "restart-no-fail" restart count should be 0
