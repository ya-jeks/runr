@systemd-run
Feature: systemd-run compatibility mode

  Scenario: Run a simple command with systemd-run and wait
    Given a running supervisor
    When I run systemd-run with arguments "--wait -- /bin/echo hello-systemd-run"
    Then the command output should contain "hello-systemd-run"
    And the command output should contain "Running as unit:"

  Scenario: Run systemd-run with ignored flags
    Given a running supervisor
    When I run systemd-run with arguments "-q --no-ask-password --collect --wait -- /bin/echo ignored-flags-test"
    Then the command output should contain "ignored-flags-test"
    And the command output should not contain "Running as unit:"

  Scenario: Run systemd-run with --unit and reuse it
    Given a running supervisor
    When I run systemd-run with arguments "--unit test-unit --wait -- /bin/echo first-run"
    Then the command output should contain "Running as unit: test-unit"
    And the command output should contain "first-run"
    When I run systemd-run with arguments "--unit test-unit --wait -- /bin/echo second-run"
    Then the command output should contain "Reusing unit: test-unit"
    And the command output should contain "second-run"

  Scenario: Run systemd-run without wait
    Given a running supervisor
    When I run systemd-run with arguments "-- /bin/sleep 60"
    Then the command output should contain "Running as unit:"
    And the command output should match "[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}"

  Scenario: Run systemd-run with --unit and reuse it while running
    Given a running supervisor
    When I run systemd-run with arguments "--unit test-unit-running -- /bin/sleep 5"
    Then the command output should contain "Running as unit: test-unit-running"
    When I run systemd-run with arguments "--unit test-unit-running --wait -- /bin/echo attach-to-running"
    Then the command output should contain "Unit test-unit-running is already running, attaching to logs..."
