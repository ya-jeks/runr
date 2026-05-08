Feature: Timer does not start service twice (systemd compatibility)

  # Systemd compatibility: if a service triggered by timer is still running,
  # the next timer trigger should NOT start a second instance.
  # This prevents resource exhaustion and race conditions.

  @timer_no_double_run
  Scenario: Long-running service is not started twice by timer
    # Setup: service that runs for 10 seconds and writes timestamp to file on each start
    # Timer triggers every 2 seconds
    # Expected: only ONE instance runs, file contains only ONE timestamp
    Given a running supervisor
    When I delete the artifact "/tmp/timer-no-double-run"
    And I add a service file "long-task.service" with:
      """
      [Service]
      Type=oneshot
      ExecStart=/bin/sh -c "echo $(date +%s.%N) >> /tmp/timer-no-double-run; sleep 10"
      Autostart=no
      Restart=no
      """
    And I add a timer file "long-task.timer" with:
      """
      [Timer]
      OnCalendar=*-*-* *:*:0/2
      """
    And I trigger a units refresh
    # Wait for timer to trigger at least 3 times (6+ seconds)
    And I wait for 7 seconds
    # Service should still be running (10 second sleep)
    Then the service "long-task" status should be "Running"
    # File should contain exactly 1 line (only one start happened)
    And the artifact "/tmp/timer-no-double-run" should contain exactly 1 line
