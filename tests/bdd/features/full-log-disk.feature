Feature: Service starts when log directory cannot be created
  Verify that a service can start and run even when the log directory
  cannot be created (e.g., parent directory has no write permissions).
  
  This tests the lazy directory creation behavior - the directory is only
  created when the first log write occurs, and if creation fails, the service
  continues running (logs are just not written to file).

  Background:
    Given a running supervisor

  Scenario: Service starts when log directory parent has no write permissions
    # Create a parent directory and remove write permissions
    # so that the log subdirectory cannot be created
    When I delete the directory "/tmp/runr-logs-no-create"
    And I add a file "/tmp/runr-logs-no-create/.keep" with:
      """
      placeholder
      """
    And I change the permissions of the directory "/tmp/runr-logs-no-create" to 0
    # Now try to start a service that wants to log to a subdirectory
    # The service should start successfully even though the log directory cannot be created
    And I add a service file "log-no-create.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo 'service is running'; sleep 100"
      Autostart=yes

      [Log]
      Directory=/tmp/runr-logs-no-create/logs
      Sink=stdout
      """
    And I trigger a units refresh
    # The service should be running despite log directory creation failure
    Then the service "log-no-create" status should be "Running"
    # The message should appear in supervisor stdout (via Sink=stdout)
    And the supervisor output should contain "service is running"
    # Cleanup: restore permissions so the directory can be deleted
    When I change the permissions of the directory "/tmp/runr-logs-no-create" to 493

  Scenario: Service continues working after log directory becomes writable
    # Start with unwritable parent directory
    When I delete the directory "/tmp/runr-logs-delayed"
    And I add a file "/tmp/runr-logs-delayed/.keep" with:
      """
      placeholder
      """
    And I change the permissions of the directory "/tmp/runr-logs-delayed" to 0
    And I add a service file "log-delayed.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo 'first message'; sleep 2; echo 'second message'; sleep 100"
      Autostart=yes

      [Log]
      Directory=/tmp/runr-logs-delayed/logs
      Sink=stdout
      """
    And I trigger a units refresh
    Then the service "log-delayed" status should be "Running"
    And the supervisor output should contain "first message"
    # Now make the parent directory writable
    When I change the permissions of the directory "/tmp/runr-logs-delayed" to 493
    And I wait for 3 seconds
    # Service should still be running
    Then the service "log-delayed" status should be "Running"
    And the supervisor output should contain "second message"
