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
