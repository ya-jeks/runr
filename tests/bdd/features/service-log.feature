Feature: Service Logging
  Check that services can log to files and that log rotation works.

  Scenario: Service logs to current.log
    Given a running supervisor
    When I delete the directory "/tmp/runr-logs-basic"
    And I add a service file "log-basic.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo 'hello log world'; sleep 100"
      Autostart=yes

      [Log]
      Directory=/tmp/runr-logs-basic
      """
    And I trigger a units refresh
    Then the service "log-basic" status should be "Running"
    And the file "/tmp/runr-logs-basic/current.log" should contain "hello log world"

  Scenario: Service rotates logs by size
    Given a running supervisor
    When I delete the directory "/tmp/runr-logs-rotate"
    And I add a service file "log-rotate.service" with:
      """
      [Service]
      # Produce more than 100 bytes of logs
      ExecStart=/bin/sh -c "echo 'line 1'; sleep 0.1; echo 'line 2'; sleep 0.1; echo 'line 3'; sleep 100"
      Autostart=yes

      [Log]
      Directory=/tmp/runr-logs-rotate
      # Very small limit to trigger rotation
      FileSize=10
      """
    And I trigger a units refresh
    Then the service "log-rotate" status should be "Running"
    # We expect current.log and at least one rotated file (likely .gz)
    And the directory "/tmp/runr-logs-rotate" should contain at least 2 files with wait 5 seconds

  Scenario: Service logs to supervisor stdout via Sink=stdout
    Given a running supervisor
    When I add a service file "log-stdout.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo 'message for supervisor stdout'; sleep 100"
      Autostart=yes

      [Log]
      Directory=/tmp/runr-logs-stdout
      Sink=stdout
      """
    And I trigger a units refresh
    Then the service "log-stdout" status should be "Running"
    And the supervisor output should contain "message for supervisor stdout"

  Scenario: Service logs to supervisor stdout without Directory
    Given a running supervisor
    When I add a service file "log-stdout-only.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo 'stdout only message'; sleep 100"
      Autostart=yes

      [Log]
      Sink=stdout
      """
    And I trigger a units refresh
    Then the service "log-stdout-only" status should be "Running"
    And the supervisor output should contain "stdout only message"

  Scenario: Service logs to supervisor stdout and file when both Sink and Directory are set
    Given a running supervisor
    When I delete the directory "/tmp/runr-logs-both"
    And I add a service file "log-both.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo 'message for both sink and file'; sleep 100"
      Autostart=yes

      [Log]
      Directory=/tmp/runr-logs-both
      Sink=stdout
      """
    And I trigger a units refresh
    Then the service "log-both" status should be "Running"
    And the supervisor output should contain "message for both sink and file"
    And the file "/tmp/runr-logs-both/current.log" should contain "message for both sink and file"

  Scenario: Service continues working when disk is full (simulated by chmod 000)
    Given a running supervisor
    When I delete the directory "/tmp/runr-logs-no-space"
    And I add a service file "log-no-space.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo 'first message'; sleep 1; echo 'second message'; sleep 100"
      Autostart=yes

      [Log]
      Directory=/tmp/runr-logs-no-space
      Sink=stdout
      """
    And I trigger a units refresh
    Then the service "log-no-space" status should be "Running"
    And the file "/tmp/runr-logs-no-space/current.log" should contain "first message"
    And the supervisor output should contain "first message"
    When I change the permissions of the directory "/tmp/runr-logs-no-space" to 0
    And I wait for 2 seconds
    Then the service "log-no-space" status should be "Running"
    And the supervisor output should contain "second message"
    And I wait for 2 seconds
    When I change the permissions of the directory "/tmp/runr-logs-no-space" to 493
    Then the file "/tmp/runr-logs-no-space/current.log" should contain "first message"
    Then the file "/tmp/runr-logs-no-space/current.log" should contain "first message"
