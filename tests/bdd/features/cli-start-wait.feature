Feature: CLI Start/Restart Wait for Running State
  As a user, I want the start and restart commands to wait for the service
  to reach Running state and report errors if it fails.

  Scenario: Start command waits for service to reach Running state
    Given a running supervisor
    When I add a service file "wait-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=off
      """
    And I run "runr daemon-reload"
    When I run "runr start wait-test"
    Then the service "wait-test" status should be "Running"

  Scenario: Restart command waits for service to reach Running state
    Given a running supervisor
    When I add a service file "restart-wait-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=off
      """
    And I run "runr daemon-reload"
    When I run "runr start restart-wait-test"
    Then the service "restart-wait-test" status should be "Running"
    When I run "runr restart restart-wait-test"
    Then the service "restart-wait-test" status should be "Running"

  Scenario: Start command fails when binary does not exist
    # Trying to start a service with a non-existent binary should fail
    Given a running supervisor
    When I add a service file "nobin-test.service" with:
      """
      [Service]
      ExecStart=/nonexistent/binary/that/does/not/exist
      Autostart=off
      Restart=no
      """
    And I run "runr daemon-reload"
    When I run "runr start nobin-test" expecting failure
    Then the command output should contain "failed to start"

  Scenario: Stop command waits for service to reach Stopped state
    Given a running supervisor
    When I add a service file "stop-wait-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=off
      """
    And I run "runr daemon-reload"
    When I run "runr start stop-wait-test"
    Then the service "stop-wait-test" status should be "Running"
    When I run "runr stop stop-wait-test"
    Then the service "stop-wait-test" status should be "Stopped"

  Scenario: Start multiple services at once
    Given a running supervisor
    When I add a service file "multi-svc-1.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=off
      """
    And I add a service file "multi-svc-2.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=off
      """
    And I add a service file "multi-svc-3.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=off
      """
    And I run "runr daemon-reload"
    When I run "runr start multi-svc-1 multi-svc-2 multi-svc-3"
    Then the service "multi-svc-1" status should be "Running"
    And the service "multi-svc-2" status should be "Running"
    And the service "multi-svc-3" status should be "Running"

  Scenario: Stop multiple services at once
    Given a running supervisor
    When I add a service file "multi-stop-1.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=off
      """
    And I add a service file "multi-stop-2.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=off
      """
    And I run "runr daemon-reload"
    When I run "runr start multi-stop-1 multi-stop-2"
    Then the service "multi-stop-1" status should be "Running"
    And the service "multi-stop-2" status should be "Running"
    When I run "runr stop multi-stop-1 multi-stop-2"
    Then the service "multi-stop-1" status should be "Stopped"
    And the service "multi-stop-2" status should be "Stopped"

  Scenario: Restart multiple services at once
    Given a running supervisor
    When I add a service file "multi-restart-1.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=off
      """
    And I add a service file "multi-restart-2.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=off
      """
    And I run "runr daemon-reload"
    When I run "runr start multi-restart-1 multi-restart-2"
    Then the service "multi-restart-1" status should be "Running"
    And the service "multi-restart-2" status should be "Running"
    When I run "runr restart multi-restart-1 multi-restart-2"
    Then the service "multi-restart-1" status should be "Running"
    And the service "multi-restart-2" status should be "Running"

  Scenario: Start mixed services and timers at once
    Given a running supervisor
    When I add a service file "mixed-svc.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=off
      """
    And I add a timer file "mixed-timer.timer" with:
      """
      [Timer]
      OnCalendar=*-*-* *:*:0/1
      """
    And I run "runr daemon-reload"
    When I run "runr stop mixed-timer.timer"
    Then the timer "mixed-timer" status should be "Stopped"
    When I run "runr start mixed-svc mixed-timer.timer"
    Then the service "mixed-svc" status should be "Running"
    And the timer "mixed-timer" status should be "Started"
    When I run "runr stop mixed-svc mixed-timer.timer"
    Then the service "mixed-svc" status should be "Stopped"
    And the timer "mixed-timer" status should be "Stopped"

  Scenario: Start oneshot service succeeds when it exits with code 0
    # Oneshot services transition to Stopped after successful execution
    # The start command should wait for Stopped state (not Running) for oneshot
    Given a running supervisor
    When I add a service file "oneshot-success.service" with:
      """
      [Service]
      Type=oneshot
      ExecStart=/bin/sh -c "echo 'oneshot completed'"
      Autostart=off
      Restart=no
      """
    And I run "runr daemon-reload"
    When I run "runr start oneshot-success"
    Then the service "oneshot-success" status should be "Stopped"