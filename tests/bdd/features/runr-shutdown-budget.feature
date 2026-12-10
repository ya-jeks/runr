Feature: Graceful shutdown follows TimeoutStopSec

  The supervisor must wait for its slowest service as long as that service is
  allowed to stop. It used to give up after a hard-coded 15 seconds, which cut
  off a database that was still flushing.

  Scenario: Shutdown waits for a service that needs longer than 15 seconds
    Given a running supervisor
    When I delete the artifact "/tmp/shutdown-budget-done"
    And I delete the artifact "/tmp/shutdown-budget-ready"
    And I add a service file "shutdown-budget.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "trap 'sleep 18; touch /tmp/shutdown-budget-done; exit 0' TERM; touch /tmp/shutdown-budget-ready; while true; do sleep 1; done"
      Restart=no
      TimeoutStopSec=60s
      """
    And I trigger a units refresh
    Then the artifact "/tmp/shutdown-budget-ready" should exist with wait 5 seconds
    And the service "shutdown-budget" status should be "Running"
    When I send signal "SIGTERM" to the supervisor
    And I wait for 3 seconds
    # The service needs 18 seconds after SIGTERM: it must not be cut short, and
    # the supervisor must still be there waiting for it.
    Then the artifact "/tmp/shutdown-budget-done" should not exist
    And the supervisor process should be alive
    Then the artifact "/tmp/shutdown-budget-done" should exist with wait 30 seconds
    And the supervisor process should not be alive

  Scenario: A Failed service does not delay the shutdown
    Given a running supervisor
    When I delete the artifact "/tmp/shutdown-failed-done"
    And I add a service file "shutdown-failed.service" with:
      """
      [Service]
      ExecStart=/non/existent/binary
      Restart=no
      """
    And I add a service file "shutdown-quick.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "trap 'touch /tmp/shutdown-failed-done; exit 0' TERM; while true; do sleep 1; done"
      Restart=no
      TimeoutStopSec=60s
      """
    And I trigger a units refresh
    Then the service "shutdown-quick" status should be "Running"
    And the service "shutdown-failed" status should be "Failed"
    # The quick service finishes right after SIGTERM: the Failed one must not
    # add the former fixed 15 second delay.
    When I send signal "SIGTERM" to the supervisor
    Then the artifact "/tmp/shutdown-failed-done" should exist with wait 5 seconds
    And the supervisor process should not be alive
