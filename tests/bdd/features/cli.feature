@cli
Feature: CLI Systemd-style Commands
  As a user, I want to use systemd-like commands to manage services and timers.

  Scenario: Basic service and timer lifecycle via unified commands
    Given a running supervisor
    When I add a service file "test-cli.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=off
      """
    And I add a service file "test-cli-choose-service.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=off
      """
    And I add a timer file "test-cli.timer" with:
      """
      [Timer]
      OnCalendar=*-*-* *:*:0/1
      Autostart=off
      """
    And I run "runr daemon-reload"

    When I run "runr start test-cli-choose-service"
    Then the service "test-cli-choose-service" status should be "Running"

    When I run "runr start test-cli.service"
    Then the service "test-cli" status should be "Running"
    
    When I run "runr stop test-cli.service"
    Then the service "test-cli" status should be "Stopped"
    
    When I run "runr start test-cli.timer"
    Then the timer "test-cli" status should be "Started"
    When I run "runr stop test-cli.timer"
    Then the timer "test-cli" status should be "Stopped"

  Scenario: Fallback to timer when service file is missing
    Given a running supervisor
    When I add a timer file "only-timer.timer" with:
      """
      [Timer]
      OnCalendar=*-*-* *:*:0/1
      """
    And I run "runr daemon-reload"
    When I run "runr start only-timer"
    Then the timer "only-timer" status should be "Started"
    When I run "runr stop only-timer"
    Then the timer "only-timer" status should be "Stopped"

  Scenario: Timer with explicit Unit field
    Given a running supervisor
    When I add a service file "target-worker.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=off
      """
    And I add a timer file "worker-trigger.timer" with:
      """
      [Timer]
      OnCalendar=*-*-* *:*:0/1
      Unit=target-worker.service
      """
    And I run "runr daemon-reload"
    When I run "runr start worker-trigger"
    Then the timer "worker-trigger" status should be "Started"
    And the service "target-worker" status should be "Stopped"
    When I run "runr stop worker-trigger"
    Then the timer "worker-trigger" status should be "Stopped"

  Scenario: Unit status fallback
    Given a running supervisor
    When I add a timer file "status-only-timer.timer" with:
      """
      [Timer]
      OnCalendar=*-*-* *:*:0/1
      """
    And I run "runr daemon-reload"
    When I run "runr start status-only-timer"
    And I run "runr status status-only-timer"
    Then the command output should contain "status-only-timer.timer"
    And the command output should contain "Started"

  Scenario: Listing units, services and timers
    Given a running supervisor
    When I add a service file "list-test-service.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      """
    And I add a timer file "list-test-timer.timer" with:
      """
      [Timer]
      OnCalendar=*-*-* *:*:0/1
      """
    And I run "runr daemon-reload"
    
    When I run "runr list-units"
    Then the command output should contain "list-test-service.service"
    And the command output should contain "list-test-timer.timer"
    
    When I run "runr list-services"
    Then the command output should contain "list-test-service"
    And the command output should not contain "list-test-timer"
    
    When I run "runr list-timers"
    Then the command output should contain "list-test-timer"
    And the command output should not contain "list-test-service"
    
    When I run "runr list-units --type service"
    Then the command output should contain "list-test-service.service"
    And the command output should not contain "list-test-timer.timer"

    When I run "runr list-units --type timer"
    Then the command output should contain "list-test-timer.timer"
    And the command output should not contain "list-test-service.service"

  Scenario: CLI synonyms for listing
    Given a running supervisor
    When I add a service file "synonym-service.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      """
    And I run "runr daemon-reload"

    When I run "runr list"
    Then the command output should contain "synonym-service.service"

    When I run "runr list-units --kind service"
    Then the command output should contain "synonym-service.service"

  Scenario: Show is an alias for status and shows uptime
    Given a running supervisor
    When I add a service file "show-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      """
    And I run "runr daemon-reload"
    And I run "runr start show-test"
    And I wait for 2 seconds
    And I run "runr show show-test"
    Then the command output should contain "show-test"
    And the command output should contain "running"
    And the command output should match "([1-9]s|[1-9][0-9]*s)"
    
    When I run "runr status show-test"
    Then the command output should contain "show-test"
    And the command output should contain "running"
    And the command output should match "([1-9]s|[1-9][0-9]*s)"

  Scenario: Show shows restart count
    Given a running supervisor
    When I add a service file "restarts.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "exit 0"
      Restart=always
      Autostart=off
      """
    And I run "runr daemon-reload"
    And I wait for 1 seconds
    # Start command may fail or succeed depending on timing (service exits immediately and restarts)
    # We ignore the result because we only care about the restart count
    When I run "runr start restarts" ignoring result
    Then the service "restarts" restart count should be at least 1
    # Check status with runr status to see if restarts is present in table output
    When I run "runr list-services"
    Then the command output should contain "restarts"
    # Columns: NAME STATE PID UPTIME RESTARTS ...
    And the command output should match "restarts\s+\S+\s+\S+\s+\S+\s+[1-9]\d*"

  Scenario: Daemon info output
    Given a running supervisor
    When I run "runr info"
    Then the command output should contain "NAME"
    And the command output should contain "VERSION"
    And the command output should contain "PID"
    And the command output should contain "STARTED_AT"
    And the command output should contain "runr"
    # Format should be YYYY-MM-DDTHH:MM:SS (20 chars approx)
    And the command output should match "\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}"
    And the command output should not match "T\d{2}:\d{2}:\d{2}\.\d+"

  Scenario: List-units TIME column shows time for running and stopped services
    # This test verifies that the TIME column in list-units output shows:
    # - For running services: the time when the service started (running_since)
    # - For stopped services: the time of last run (down_since)
    Given a running supervisor
    When I add a service file "time-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=off
      """
    And I run "runr daemon-reload"
    
    # Start the service and verify TIME column shows a timestamp
    When I run "runr start time-test"
    And I wait for 1 seconds
    And I run "runr list-units"
    Then the command output should contain "time-test.service"
    # TIME column should contain a valid timestamp (YYYY-MM-DDTHH:MM:SS format)
    And the command output should match "time-test\.service\s+Service\s+Running\s+\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}"
    
    # Stop the service and verify TIME column still shows the last run timestamp
    When I run "runr stop time-test"
    And I wait for 1 seconds
    And I run "runr list-units"
    Then the command output should contain "time-test.service"
    # For stopped service, TIME should still show the last run time (not empty or "-")
    And the command output should match "time-test\.service\s+Service\s+Stopped\s+\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}"
