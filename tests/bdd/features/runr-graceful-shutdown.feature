Feature: Runr Graceful Shutdown

  Scenario: Runr stops services gracefully on http /shutdown
    Given a running supervisor
    When I delete the artifact "/tmp/shutdown-artifact"
    And I add a service file "shutdown-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 100"
      ExecStop=/bin/sh -c "touch /tmp/shutdown-artifact"
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "shutdown-test" status should be "Running"
    And the artifact "/tmp/shutdown-artifact" should not exist
    When I shutdown the supervisor
    Then the artifact "/tmp/shutdown-artifact" should exist with wait 5 seconds

  Scenario: Runr stops services gracefully on SIGTERM
    Given a running supervisor
    When I delete the artifact "/tmp/shutdown-sigterm-artifact"
    And I add a service file "shutdown-sigterm-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 100"
      ExecStop=/bin/sh -c "touch /tmp/shutdown-sigterm-artifact"
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "shutdown-sigterm-test" status should be "Running"
    And the artifact "/tmp/shutdown-sigterm-artifact" should not exist
    When I send signal "SIGTERM" to the supervisor
    Then the artifact "/tmp/shutdown-sigterm-artifact" should exist with wait 5 seconds

  Scenario: Runr kills services ignoring SIGTERM after TimeoutStopSec on shutdown
    Given a running supervisor
    When I delete the artifact "/tmp/shutdown-timeout-artifact"
    And I delete the artifact "/tmp/shutdown-heartbeat"
    And I add a service file "shutdown-timeout-test.service" with:
      """
      [Service]
      # Trap TERM, but continue working (heartbeating)
      # Heartbeat every 0.5s. TimeoutStopSec=4.
      # Expect at least 6 heartbeats (approx 3s+) to ensure it was running during most of the timeout.
      ExecStart=/bin/sh -c "trap 'touch /tmp/shutdown-timeout-artifact' TERM; while true; do echo 'tick' >> /tmp/shutdown-heartbeat; sleep 0.5; done"
      TimeoutStopSec=4
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "shutdown-timeout-test" status should be "Running"
    And the artifact "/tmp/shutdown-timeout-artifact" should not exist
    When I shutdown the supervisor
    Then the artifact "/tmp/shutdown-timeout-artifact" should exist with wait 5 seconds
    And the artifact "/tmp/shutdown-heartbeat" should contain at least 6 lines
