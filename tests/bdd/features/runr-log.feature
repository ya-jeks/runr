Feature: CLI log command
  Test the `runr log` command for streaming service logs.

  Background:
    Given a running supervisor

  Scenario: Show last N lines of service log
    When I delete the directory "/tmp/runr-cli-log-test"
    And I add a service file "cli-log-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo 'line1'; echo 'line2'; echo 'line3'; echo 'line4'; echo 'line5'; sleep 100"
      Autostart=yes

      [Log]
      Directory=/tmp/runr-cli-log-test
      """
    And I trigger a units refresh
    Then the service "cli-log-test" status should be "Running"
    And the file "/tmp/runr-cli-log-test/current.log" should contain "line5"
    When I run "runr log cli-log-test.service -n 3"
    Then the command output should contain "line3"
    And the command output should contain "line4"
    And the command output should contain "line5"

  @log-debug
  Scenario: Show error when log directory not configured
    When I add a service file "cli-log-no-dir-err.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 100"
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "cli-log-no-dir-err" status should be "Running"
    When I run "runr log cli-log-no-dir-err.service" expecting failure
    Then the command output should contain "log directory not configured"

  Scenario: Default to 10 lines when -n not specified
    When I delete the directory "/tmp/runr-cli-log-default"
    And I add a service file "cli-log-default.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "for i in $(seq 1 15); do echo line$i; done; sleep 100"
      Autostart=yes

      [Log]
      Directory=/tmp/runr-cli-log-default
      """
    And I trigger a units refresh
    Then the service "cli-log-default" status should be "Running"
    And the file "/tmp/runr-cli-log-default/current.log" should contain "line15"
    When I run "runr log cli-log-default.service"
    Then the command output should contain "line15"
    And the command output should contain "line6"
