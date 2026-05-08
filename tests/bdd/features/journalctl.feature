Feature: journalctl compatibility mode
  @journalctl
  Scenario: journalctl shows logs for a unit
    Given a running supervisor
    And a service "test-svc.service" with config:
      """
      [Service]
      ExecStart=/bin/sh -c "echo line1; echo line2; sleep 60"

      [Log]
      Directory=/tmp/test-svc-logs
      """
    And I start the service "test-svc"
    And I trigger a units refresh
    And I wait for 2 seconds
    When I run journalctl command "-u test-svc"
    Then the command output should contain "line1"
    And the command output should contain "line2"

  @journalctl
  Scenario: journalctl limits lines with -n
    Given a running supervisor
    And a service "test-svc.service" with config:
      """
      [Service]
      ExecStart=/bin/sh -c "echo line1; echo line2; echo line3; sleep 60"

      [Log]
      Directory=/tmp/test-svc-logs-n
      """
    And I start the service "test-svc"
    And I trigger a units refresh
    And I wait for 2 seconds
    When I run journalctl command "-u test-svc -n 1"
    Then the command output should contain "line3"
    And the command output should not contain "line1"

  @journalctl
  Scenario: journalctl ignores -x and -e flags
    Given a running supervisor
    And a service "test-svc.service" with config:
      """
      [Service]
      ExecStart=/bin/sh -c "echo line1; sleep 60"

      [Log]
      Directory=/tmp/test-svc-logs-xe
      """
    And I start the service "test-svc"
    And I trigger a units refresh
    And I wait for 2 seconds
    When I run journalctl command "-u test-svc -xe"
    Then the command output should contain "line1"

  @journalctl
  Scenario: journalctl shows logs for multiple units
    Given a running supervisor
    And a service "svc1.service" with config:
      """
      [Service]
      ExecStart=/bin/sh -c "echo log1; sleep 60"

      [Log]
      Directory=/tmp/svc1-logs
      """
    And a service "svc2.service" with config:
      """
      [Service]
      ExecStart=/bin/sh -c "echo log2; sleep 60"

      [Log]
      Directory=/tmp/svc2-logs
      """
    And I start the service "svc1"
    And I start the service "svc2"
    And I trigger a units refresh
    And I wait for 2 seconds
    When I run journalctl command "-u svc1 -u svc2"
    Then the command output should contain "log1"
    And the command output should contain "-- Unit svc2 --"
    And the command output should contain "log2"

  @journalctl
  Scenario: journalctl follows logs for multiple units
    Given a running supervisor
    And a service "svc1.service" with config:
      """
      [Service]
      ExecStart=/bin/sh -c "echo log1; sleep 60"

      [Log]
      Directory=/tmp/svc1-follow-logs
      """
    And a service "svc2.service" with config:
      """
      [Service]
      ExecStart=/bin/sh -c "echo log2; sleep 60"

      [Log]
      Directory=/tmp/svc2-follow-logs
      """
    And I start the service "svc1"
    And I start the service "svc2"
    And I trigger a units refresh
    And I wait for 2 seconds
    When I run journalctl command with timeout "-f -u svc1 -u svc2"
    Then the command output should contain "[svc1]"
    And the command output should contain "log1"
    And the command output should contain "[svc2]"
    And the command output should contain "log2"
