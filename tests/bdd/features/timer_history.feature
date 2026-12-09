Feature: Timer History
  As a user
  I want to see the history of timer runs
  To verify that my tasks are executed as scheduled

  Background:
    Given a running supervisor

  @timer-history
  Scenario: Timer records run history on startup
    When I add a service file "test-service.service" with:
      """
      [Service]
      ExecStart=/bin/echo "hello"
      Autostart=no
      """
    And I add a timer file "test-timer.timer" with:
      """
      [Timer]
      OnStartupSec=1s
      Unit=test-service.service
      """
    And I trigger a units refresh
    And I start the timer "test-timer"
    And I wait for 5 seconds
    When I run "runr timer-history test-timer"
    Then the command output should contain "SUCCESS"
    And the command output should contain "test-service"

  @timer-history
  Scenario: A firing that finds the service still running is recorded as skipped
    # The history used to show a successful start for a run that did not happen.
    When I add a service file "skip-service.service" with:
      """
      [Service]
      ExecStart=/bin/sleep 120
      Autostart=yes
      """
    And I add a timer file "skip-timer.timer" with:
      """
      [Timer]
      OnCalendar=*:*:0/5
      Unit=skip-service.service
      """
    And I trigger a units refresh
    Then the service "skip-service" status should be "Running"
    # Every five seconds the timer finds the service running from its autostart.
    And I wait for 7 seconds
    When I run "runr timer-history skip-timer"
    Then the command output should contain "SKIPPED"
    And the command output should not contain "SUCCESS"
