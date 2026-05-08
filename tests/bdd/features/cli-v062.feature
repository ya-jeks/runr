@cli
Feature: CLI v0.6.2 UX improvements
  As a sysadmin, I want silent action output, short background IDs,
  --now flag for enable/disable, --quiet/--color flags, and service enable/disable.

  # --- Silent action output ---

  Scenario: Start/stop service produces no table output
    Given a running supervisor
    When I add a service file "silent-svc.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=off
      """
    And I run "runr daemon-reload"
    And I run "runr start silent-svc"
    Then the service "silent-svc" status should be "Running"
    And the command stdout should be empty

    When I run "runr stop silent-svc"
    Then the service "silent-svc" status should be "Stopped"
    And the command stdout should be empty

  # --- --quiet flag ---

  Scenario: --quiet suppresses table output
    Given a running supervisor
    When I add a service file "quiet-svc.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      """
    And I run "runr daemon-reload"
    Then the service "quiet-svc" status should be "Running"

    When I run "runr --quiet list-services"
    Then the command stdout should be empty

  # --- --now flag for enable/disable ---

  Scenario: Enable with --now starts a timer
    Given a running supervisor
    When I add a service file "now-svc.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo hello"
      Type=oneshot
      Restart=no
      Autostart=off
      """
    And I add a timer file "now-svc.timer" with:
      """
      [Timer]
      OnCalendar=Mon..Sun 00:00:00
      """
    And I run "runr daemon-reload"
    And I run "runr enable now-svc.timer --now"
    Then the command stdout should be empty

  Scenario: Enable without --now only changes autostart
    Given a running supervisor
    When I add a service file "nonow-svc.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo hello"
      Type=oneshot
      Restart=no
      Autostart=off
      """
    And I add a timer file "nonow-svc.timer" with:
      """
      [Timer]
      OnCalendar=Mon..Sun 00:00:00
      """
    And I run "runr daemon-reload"
    And I run "runr enable nonow-svc.timer"
    Then the command stdout should be empty

  # --- Service enable/disable ---

  Scenario: Enable and disable a service changes autostart on disk
    Given a running supervisor
    When I add a service file "endis-svc.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=yes
      """
    And I run "runr daemon-reload"
    Then the service "endis-svc" status should be "Running"

    When I run "runr disable endis-svc.service"
    Then the command stdout should be empty

    When I run "runr is-enabled endis-svc" expecting exit code 1
    Then the command output should contain "disabled"

    When I run "runr enable endis-svc.service"
    Then the command stdout should be empty

    When I run "runr is-enabled endis-svc" expecting exit code 0
    Then the command output should contain "enabled"

  # --- Background short ID ---

  Scenario: Background status with short ID prefix
    Given a running supervisor
    When I run "runr background run -- /bin/sleep 60"
    And I save the background service id from output
    And I save the first 8 chars of saved id as short id
    And I run "runr background status {short_id}"
    Then the command output should contain "Running"

  # --- Background log colorization ---

  Scenario: Background log output works
    Given a running supervisor
    When I run "runr background run -- /bin/echo hello-from-bg"
    And I save the background service id from output
    Then the background service status should contain "Exited" with wait 5 seconds
    And I wait for 1 seconds
    When I run "runr background log {saved_id}"
    Then the command output should contain "hello-from-bg"
