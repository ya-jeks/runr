Feature: Timer Service Logging
  Check that services triggered by timers correctly log to files when Directory is configured.

  Scenario: Service triggered by timer logs to current.log
    Given a running supervisor
    When I delete the artifact "/tmp/runr-timer-logs"
    And I add a service file "timer-logged.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo 'timer triggered log message'; sleep 1"
      Autostart=no
      Type=oneshot
      Restart=no

      [Log]
      Directory=/tmp/runr-timer-logs
      """
    And I add a timer file "timer-logged.timer" with:
      """
      [Timer]
      OnCalendar=*-*-* *:*:0/1
      """
    And I trigger a units refresh
    Then the artifact "/tmp/runr-timer-logs/current.log" should contain "timer triggered log message"

  Scenario: Service triggered by timer with WorkingDirectory logs to current.log
    Given a running supervisor
    When I delete the artifact "/tmp/runr-timer-logs-wd"
    And I add a service file "timer-logged-wd.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo 'working directory is ' $(pwd); echo 'timer triggered log message with wd'"
      WorkingDirectory=/tmp
      Autostart=no
      Type=oneshot
      Restart=no

      [Log]
      Directory=/tmp/runr-timer-logs-wd
      """
    And I add a timer file "timer-logged-wd.timer" with:
      """
      [Timer]
      OnCalendar=*-*-* *:*:0/1
      """
    And I trigger a units refresh
    Then the artifact "/tmp/runr-timer-logs-wd/current.log" should contain "working directory is"
    And the artifact "/tmp/runr-timer-logs-wd/current.log" should contain "/tmp"
    And the artifact "/tmp/runr-timer-logs-wd/current.log" should contain "timer triggered log message with wd"

  Scenario: Service triggered by timer with relative Directory in [Log]
    Given a running supervisor
    When I delete the artifact "relative-timer-logs"
    And I add a service file "timer-logged-rel.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo 'timer triggered log message relative'"
      Autostart=no
      Type=oneshot
      Restart=no

      [Log]
      Directory=relative-timer-logs
      """
    And I add a timer file "timer-logged-rel.timer" with:
      """
      [Timer]
      OnCalendar=*-*-* *:*:0/1
      """
    And I trigger a units refresh
    Then the artifact "relative-timer-logs/current.log" should contain "timer triggered log message relative"

