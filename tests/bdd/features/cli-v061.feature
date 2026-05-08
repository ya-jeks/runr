@cli
Feature: CLI v0.6.1 improvements
  As a user, I want state filters, check commands, summary header, cat, and config properties.

  # --- State filter ---

  Scenario: list-services --state filters by running/stopped
    Given a running supervisor
    When I add a service file "sf-running.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      """
    And I add a service file "sf-stopped.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=off
      """
    And I run "runr daemon-reload"
    Then the service "sf-running" status should be "Running"

    When I run "runr list-services --state running"
    Then the command output should contain "sf-running"
    And the command output should not contain "sf-stopped"

    When I run "runr list-services --state stopped"
    Then the command output should contain "sf-stopped"
    And the command output should not contain "sf-running"

  Scenario: list-units --state is case-insensitive
    Given a running supervisor
    When I add a service file "ci-svc.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      """
    And I run "runr daemon-reload"
    Then the service "ci-svc" status should be "Running"

    When I run "runr list-units --state Running"
    Then the command output should contain "ci-svc"

    When I run "runr list-units --state RUNNING"
    Then the command output should contain "ci-svc"

  Scenario: list-timers --state filters started/stopped
    Given a running supervisor
    When I add a timer file "tf-started.timer" with:
      """
      [Timer]
      OnCalendar=*-*-* *:*:0/1
      """
    And I add a timer file "tf-stopped.timer" with:
      """
      [Timer]
      OnCalendar=*-*-* *:*:0/1
      Autostart=off
      """
    And I run "runr daemon-reload"
    Then the timer "tf-started" status should be "Started"

    When I run "runr list-timers --state Started"
    Then the command output should contain "tf-started"
    And the command output should not contain "tf-stopped"

  # --- Check commands ---

  Scenario: is-active returns exit 0 for running service
    Given a running supervisor
    When I add a service file "ia-running.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      """
    And I run "runr daemon-reload"
    Then the service "ia-running" status should be "Running"

    When I run "runr is-active ia-running" expecting exit code 0
    Then the command output should contain "active"

  Scenario: is-active returns exit 3 for stopped service
    Given a running supervisor
    When I add a service file "ia-stopped.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=off
      """
    And I run "runr daemon-reload"

    When I run "runr is-active ia-stopped" expecting exit code 3
    Then the command output should contain "inactive"

  Scenario: is-failed returns exit 0 for failed service
    Given a running supervisor
    When I add a service file "if-failed.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "exit 1"
      Restart=no
      """
    And I run "runr daemon-reload"
    Then the service "if-failed" status should be "Failed"

    When I run "runr is-failed if-failed" expecting exit code 0
    Then the command output should contain "failed"

  Scenario: is-failed returns exit 1 for running service
    Given a running supervisor
    When I add a service file "if-running.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      """
    And I run "runr daemon-reload"
    Then the service "if-running" status should be "Running"

    When I run "runr is-failed if-running" expecting exit code 1
    Then the command output should contain "active"

  Scenario: is-enabled returns exit 0 for enabled and exit 1 for disabled
    Given a running supervisor
    When I add a service file "ie-enabled.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=yes
      """
    And I add a service file "ie-disabled.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=off
      """
    And I run "runr daemon-reload"

    When I run "runr is-enabled ie-enabled" expecting exit code 0
    Then the command output should contain "enabled"

    When I run "runr is-enabled ie-disabled" expecting exit code 1
    Then the command output should contain "disabled"

  # --- Summary header ---

  Scenario: list-services shows summary header
    Given a running supervisor
    When I add a service file "sh-svc1.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      """
    And I add a service file "sh-svc2.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=off
      """
    And I run "runr daemon-reload"
    Then the service "sh-svc1" status should be "Running"

    When I run "runr list-services"
    Then the command output should match "\d+ loaded"
    And the command output should match "\d+ running"

  Scenario: --no-header suppresses summary
    Given a running supervisor
    When I add a service file "nh-svc.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      """
    And I run "runr daemon-reload"
    Then the service "nh-svc" status should be "Running"

    When I run "runr list-services --no-header"
    Then the command output should not match "\d+ loaded"
    And the command output should contain "nh-svc"

  # --- Cat command ---

  Scenario: cat prints service config
    Given a running supervisor
    When I add a service file "cat-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      """
    And I run "runr daemon-reload"

    When I run "runr cat cat-test"
    Then the command output should contain "[Service]"
    And the command output should contain "ExecStart="

  # --- Config properties ---

  Scenario: Detailed status shows config properties
    Given a running supervisor
    When I add a service file "cp-detail.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Restart=always
      KillMode=process
      """
    And I run "runr daemon-reload"
    Then the service "cp-detail" status should be "Running"

    When I run "runr status cp-detail"
    Then the command output should contain "ExecStart:"
    And the command output should contain "Restart:"
    And the command output should contain "KillMode:"

  Scenario: systemctl show includes config properties
    Given a running supervisor
    And a service "cp-show.service" with config:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      KillMode=process
      """
    And I trigger a units refresh
    When I start the service "cp-show"
    And I run systemctl command "show cp-show"
    Then the command output should match "ExecStart=.+"
    And the command output should match "KillMode=.+"
    And the command output should match "TimeoutStopUSec=.+"

  Scenario: status --json includes config fields
    Given a running supervisor
    When I add a service file "cp-json.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Restart=always
      """
    And I run "runr daemon-reload"
    Then the service "cp-json" status should be "Running"

    When I run "runr status cp-json --json"
    Then the command output should contain "exec_start"
    And the command output should contain "restart_policy"
